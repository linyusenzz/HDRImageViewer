//! Single-layer, opaque BT.2020 NCL 10-bit YCbCr. Keep the decoder's
//! source codes and defer the matrix to the GPU. Everything else uses the
//! regular RGBA decoder, including images with gain maps and ICC overrides.
use super::*;

const YCBCR: i32 = 0;
const UNDEFINED: i32 = 99;

// libheif chroma identifiers. Each component occupies one R16 texel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sampling {
    Yuv420 = 1,
    Yuv422 = 2,
    Yuv444 = 3,
}

impl Sampling {
    fn shifts(self) -> (u32, u32) {
        match self {
            Self::Yuv420 => (1, 1),
            Self::Yuv422 => (1, 0),
            Self::Yuv444 => (0, 0),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Yuv420 => "4:2:0",
            Self::Yuv422 => "4:2:2",
            Self::Yuv444 => "4:4:4",
        }
    }
    fn bytes(self, width: u32, height: u32) -> u64 {
        let (x, y) = self.shifts();
        u64::from(width) * u64::from(height) * 2
            + u64::from(width >> x) * u64::from(height >> y) * 4
    }
}

// Prefix of heif_decoding_options through version 10 in the bundled libheif.
// In older versions a null output profile can re-encode YUV through RGB
// using a different matrix, so never request planar output without passthrough.
#[repr(C)]
struct Options {
    version: u8,
    ignore_transformations: u8,
    progress: [Handle; 4],
    convert_hdr: u8,
    strict: u8,
    decoder_id: Handle,
    color_conversion_options: [u32; 4],
    cancel: Handle,
    color_ext: Handle,
    ignore_editlist: i32,
    output_nclx: Handle,
    library_threads: i32,
    codec_threads: i32,
    autocorrect: u8,
    passthrough: u8,
}

pub(crate) struct Channel {
    pub data: *const c_void,
    pub stride: u32,
    pub width: u32,
    pub height: u32,
}

impl Channel {
    fn at(&self, x: usize, y: usize) -> f32 {
        assert!(x < self.width as usize && y < self.height as usize);
        // SAFETY: stride and the visible 16-bit samples were checked during
        // decode. A shared borrow never outlives the owning Plane.
        unsafe {
            self.data
                .cast::<u8>()
                .add(y * self.stride as usize + x * 2)
                .cast::<u16>()
                .read_unaligned() as f32
        }
    }
}

pub(crate) struct Yuv {
    planes: [Channel; 3],
    pub sampling: Sampling,
    pub full: bool,
}

impl Yuv {
    pub fn channels(&self) -> &[Channel; 3] {
        &self.planes
    }
    pub fn texture_bytes(&self) -> u64 {
        self.sampling
            .bytes(self.planes[0].width, self.planes[0].height)
    }

    // Only for sparse tone-meter samples and small filmstrip previews.
    // Keep nearest chroma, 10-bit rounding and operation order identical to
    // libheif's RGBA conversion and the GPU's ReadSourceTexel.
    pub fn rgb(&self, x: usize, y: usize) -> [u16; 3] {
        let [luma, u, v] = &self.planes;
        let mut l = luma.at(x, y);
        let (sx, sy) = self.sampling.shifts();
        let mut cb = u.at(x >> sx, y >> sy) - 512.;
        let mut cr = v.at(x >> sx, y >> sy) - 512.;
        if !self.full {
            l = (l - 64.) * 1.1689;
            cb *= 1.1429;
            cr *= 1.1429;
        }
        const KR: f32 = 0.2627;
        const KB: f32 = 0.0593;
        const G_CB: f32 = 2. * KB * (1. - KB) / (KB + KR - 1.);
        const G_CR: f32 = 2. * KR * (1. - KR) / (KB + KR - 1.);
        [
            l + 2. * (1. - KR) * cr,
            l + G_CB * cb + G_CR * cr,
            l + 2. * (1. - KB) * cb,
        ]
        .map(|v| (v + 0.5).clamp(0., 1023.) as u16)
    }
}

pub(super) struct Decoded {
    image: Owned,
    planes: Box<Yuv>,
    pub tags: [i32; 4],
}

impl Decoded {
    pub fn finish(self, handle: Owned, input: Option<Arc<Vec<u8>>>) -> Image {
        let width = self.planes.planes[0].width;
        let height = self.planes.planes[0].height;
        let plane = Plane {
            _image: self.image,
            handle,
            input,
            data: ptr::null(),
            stride: 0,
            yuv: Some(self.planes),
            width,
            height,
            bits: 10,
            has_alpha: false,
            nclx: Some(self.tags),
            icc: false,
            pq: self.tags[1] == 16,
            hlg: self.tags[1] == 18,
            rec709: false,
            bt2020: true,
            p3: false,
            #[cfg(test)]
            bt709: false,
            gamut: Some(2.),
            linear: false,
        };
        Image {
            width,
            height,
            has_alpha: false,
            pixels: Pixels::Heif(plane),
        }
    }
}

pub(super) fn decode(
    api: &Api,
    context: &Owned,
    handle: &Owned,
    limit: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Load<Decoded>>, String> {
    let Some(tags @ [9, 16 | 18, 9, 0 | 1]) = handle_nclx(api, handle) else {
        return Ok(None);
    };
    // SAFETY: options come from libheif. Access only the version byte
    // before establishing that the full prefix exists. Request the native
    // sampling, never a silent conversion of a 4:4:4 source into 4:2:0.
    unsafe {
        let h = handle.0;
        let w = (api.heif_image_handle_get_width)(h);
        let height = (api.heif_image_handle_get_height)(h);
        if !(2..=16384).contains(&w)
            || !(2..=16384).contains(&height)
            || (w | height) & 1 != 0
            || (api.heif_image_handle_has_alpha_channel)(h) != 0
            || (api.heif_image_handle_get_luma_bits_per_pixel)(h) != 10
            || (api.heif_image_handle_get_raw_color_profile_size)(h) != 0
            || tmap(api, context, handle).is_some()
        {
            return Ok(None);
        }
        // Determine the budget before decoding. This is only a hint, so
        // validate the actual decoded layout and NCLX again below.
        let (mut colors, mut chroma) = (UNDEFINED, UNDEFINED);
        if (api.heif_image_handle_get_preferred_decoding_colorspace)(h, &mut colors, &mut chroma)
            .code
            != 0
            || colors != YCBCR
        {
            return Ok(None);
        }
        let sampling = match chroma {
            1 => Sampling::Yuv420,
            2 => Sampling::Yuv422,
            3 => Sampling::Yuv444,
            _ => return Ok(None),
        };
        let bytes = sampling.bytes(w as u32, height as u32);
        if bytes > MAX_BYTES as u64 {
            return Ok(None);
        }
        if limit.is_some_and(|n| n < bytes) {
            return Ok(Some(Load::OverBudget(bytes)));
        }
        let Ok(options) = Owned::new(
            (api.heif_decoding_options_alloc)(),
            api.heif_decoding_options_free,
        ) else {
            return Ok(None);
        };
        if options.0.cast::<u8>().read() < 10 {
            return Ok(None);
        }
        (*options.0.cast::<Options>()).passthrough = 1;
        // Single-item HEVC defaults to serial decoding. Keep the decoder's
        // own scheduling for AV1 and grids (already parallel across tiles).
        let id = (api.heif_image_handle_get_item_id)(h);
        if (api.heif_item_get_item_type)(context.0, id) == u32::from_be_bytes(*b"hvc1") {
            let workers = crate::decode::pixel_workers(w as usize * height as usize);
            (*options.0.cast::<Options>()).codec_threads = workers as i32;
        }
        check_cancelled(cancelled)?;
        let mut raw = ptr::null_mut();
        if (api.heif_decode_image)(h, &mut raw, UNDEFINED, UNDEFINED, options.0).code != 0 {
            return Ok(None);
        }
        let image = Owned::new(raw, api.heif_image_release)?;
        check_cancelled(cancelled)?;
        if (api.heif_image_get_colorspace)(raw) != YCBCR
            || (api.heif_image_get_chroma_format)(raw) != chroma
        {
            return Ok(None);
        }
        let mut profile = ptr::null_mut();
        if (api.heif_image_get_nclx_color_profile)(raw, &mut profile).code != 0
            || nclx_tags(api, profile) != Some(tags)
        {
            return Ok(None);
        }
        let channel = |index: i32| {
            let width = (api.heif_image_get_width)(raw, index);
            let rows = (api.heif_image_get_height)(raw, index);
            let (sx, sy) = if index == 0 {
                (0, 0)
            } else {
                sampling.shifts()
            };
            if (width, rows) != (w >> sx, height >> sy)
                || (api.heif_image_get_bits_per_pixel)(raw, index) != 16
                || (api.heif_image_get_bits_per_pixel_range)(raw, index) != 10
            {
                return None;
            }
            let mut stride = 0;
            let data = (api.heif_image_get_plane_readonly2)(raw, index, &mut stride);
            if data.is_null() || dimensions(width, rows, 2, stride).is_err() {
                return None;
            }
            Some(Channel {
                data,
                stride: stride as u32,
                width: width as u32,
                height: rows as u32,
            })
        };
        let [Some(y), Some(cb), Some(cr)] = [0, 1, 2].map(channel) else {
            return Ok(None);
        };
        let planes = Box::new(Yuv {
            planes: [y, cb, cr],
            sampling,
            full: tags[3] == 1,
        });
        Ok(Some(Load::Ready(Decoded {
            image,
            planes,
            tags,
        })))
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
#[test]
fn libheif_options_layout() {
    assert_eq!(std::mem::offset_of!(Options, codec_threads), 108);
    assert_eq!(std::mem::offset_of!(Options, passthrough), 113);
}
