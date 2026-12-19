//! Ultra HDR encoding using the pinned libultrahdr build including the
//! project's HEIF/AVIF backend. Same quality settings as GainMapHdrExportService.
use crate::renderer::output::{Bitmap, GainCodec};
use std::{ffi::c_void, io::Write, ptr};
type Handle = *mut c_void;
#[repr(C)]
struct Raw {
    format: i32,
    gamut: i32,
    transfer: i32,
    range: i32,
    width: u32,
    height: u32,
    planes: [*mut u8; 3],
    stride: [u32; 3],
}
#[repr(C)]
struct Compressed {
    data: *const u8,
    size: usize,
    capacity: usize,
    gamut: i32,
    transfer: i32,
    range: i32,
}
#[repr(C)]
struct Status {
    code: i32,
    has_detail: i32,
    detail: [u8; 256],
}
impl Status {
    fn check(self) -> Result<(), String> {
        if self.code == 0 {
            return Ok(());
        }
        let end = if self.has_detail != 0 {
            self.detail
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(self.detail.len())
        } else {
            0
        };
        Err(format!(
            "{} · {} ({}) {}",
            tr!(HdrPreviewModeGainMap),
            tr!(EncodeFailed),
            self.code,
            String::from_utf8_lossy(&self.detail[..end])
        ))
    }
}
crate::native::native_api! {
    Api,"libuhdr.dll";
    uhdr_create_encoder()->Handle;
    uhdr_release_encoder(Handle);
    uhdr_enc_set_compressed_image(Handle,*mut Compressed,i32)->Status;
    uhdr_enc_set_gainmap_image(Handle,*mut Compressed,*mut Parameters)->Status;
    uhdr_enc_set_raw_image(Handle,*mut Raw,i32)->Status;
    uhdr_enc_set_output_format(Handle,i32)->Status;
    uhdr_enc_set_quality(Handle,i32,i32)->Status;
    uhdr_enc_set_using_multi_channel_gainmap(Handle,i32)->Status;
    uhdr_enc_set_gainmap_scale_factor(Handle,i32)->Status;
    uhdr_enc_set_gainmap_gamma(Handle,f32)->Status;
    uhdr_enc_set_preset(Handle,i32)->Status;
    uhdr_enc_set_target_display_peak_brightness(Handle,f32)->Status;
    uhdr_encode(Handle)->Status;
    uhdr_get_encoded_stream(Handle)->*const Compressed;
}
struct Encoder(Handle, &'static Api);
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { (self.1.uhdr_release_encoder)(self.0) }
    }
}

const MAX_DIMENSION: u32 = 8_192;

pub fn encode(
    out: &mut impl Write,
    mut image: Bitmap,
    codec: GainCodec,
    rgb: bool,
) -> Result<(), String> {
    let (w, h) = (image.width, image.height);
    if !(1..=MAX_DIMENSION).contains(&w)
        || !(1..=MAX_DIMENSION).contains(&h)
        || u64::from(w) * u64::from(h) * 8 > 1 << 30
        || image.pixels.len() != w as usize * h as usize * 8
    {
        return Err(tr!(BadGainSize).into());
    }
    let mut owner = Encoder::new()?;
    let (enc, api) = (owner.0, owner.1);
    let mut raw = Raw {
        format: 4,
        gamut: 2,
        transfer: 0,
        range: 1, // linear BT.2100 RGBAHalf, full range
        width: w,
        height: h,
        planes: [image.pixels.as_mut_ptr(), ptr::null_mut(), ptr::null_mut()],
        stride: [w, 0, 0],
    };
    // SAFETY: the packed input remains alive until set_raw_image copies it.
    // The output is owned by the encoder and borrowed only for write_all.
    unsafe {
        (api.uhdr_enc_set_raw_image)(enc, &mut raw, 0).check()?;
        drop(image);
        let output = match codec {
            GainCodec::Jpeg => 0,
            GainCodec::Heic => 1,
            GainCodec::Avif => 2,
        };
        (api.uhdr_enc_set_output_format)(enc, output).check()?;
        (api.uhdr_enc_set_quality)(enc, 95, 2).check()?; // UHDR_BASE_IMG
        (api.uhdr_enc_set_quality)(enc, 95, 3).check()?; // UHDR_GAIN_MAP_IMG
        (api.uhdr_enc_set_using_multi_channel_gainmap)(enc, rgb.into()).check()?;
        (api.uhdr_enc_set_gainmap_scale_factor)(enc, 1).check()?;
        (api.uhdr_enc_set_gainmap_gamma)(enc, 1.).check()?;
        (api.uhdr_enc_set_preset)(enc, 1).check()?;
        (api.uhdr_enc_set_target_display_peak_brightness)(enc, 1000.).check()?;
        out.write_all(owner.finish()?).map_err(|e| e.to_string())
    }
}

impl Encoder {
    fn new() -> Result<Self, String> {
        let api = Api::get()?;
        let enc = unsafe { (api.uhdr_create_encoder)() };
        if enc.is_null() {
            return Err(tr!(GainEncoder).into());
        }
        Ok(Self(enc, api))
    }
    fn finish(&mut self) -> Result<&[u8], String> {
        let Self(enc, api) = *self;
        // SAFETY: the encoder owns the compressed buffer until release.
        unsafe {
            (api.uhdr_encode)(enc).check()?;
            let result = (api.uhdr_get_encoded_stream)(enc)
                .as_ref()
                .ok_or(tr!(NoGainData))?;
            if result.data.is_null()
                || result.size == 0
                || result.size > result.capacity
                || result.size > isize::MAX as usize
            {
                return Err(tr!(BadGainData).into());
            }
            Ok(std::slice::from_raw_parts(result.data, result.size))
        }
    }
}

#[repr(C)]
struct Parameters {
    max: [f32; 3],
    min: [f32; 3],
    gamma: [f32; 3],
    sdr: [f32; 3],
    hdr: [f32; 3],
    capacity: [f32; 2],
    use_base: i32,
}

pub fn pack_jpeg(
    out: &mut impl Write,
    base: &[u8],
    map: &[u8],
    meta: super::Metadata,
) -> Result<(), String> {
    if meta.apple
        || meta.headroom[0].partial_cmp(&meta.headroom[1]) != Some(std::cmp::Ordering::Less)
    {
        return Err(tr!(CannotPreserve).into());
    }
    let mut owner = Encoder::new()?;
    let (enc, api) = (owner.0, owner.1);
    let [min, max, gamma, sdr, hdr] = meta.params.map(|[r, g, b, _]| [r, g, b]);
    // ISO and XMP store log2 stops. The encoder's metadata API expects
    // linear ratios, including both capacity endpoints.
    let mut params = Parameters {
        max: max.map(f32::exp2),
        min: min.map(f32::exp2),
        gamma,
        sdr,
        hdr,
        capacity: meta.headroom.map(f32::exp2),
        use_base: meta.use_base.into(),
    };
    let compressed = |bytes: &[u8], gamut: f32| Compressed {
        data: bytes.as_ptr(),
        size: bytes.len(),
        capacity: bytes.len(),
        gamut: match gamut as i32 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => -1,
        },
        transfer: -1,
        range: -1,
    };
    let mut first = compressed(base, meta.base_gamut);
    let mut second = compressed(map, meta.alternate_gamut);
    // SAFETY: both JPEGs and metadata are live for the entire encode.
    unsafe {
        (api.uhdr_enc_set_compressed_image)(enc, &mut first, 2).check()?;
        (api.uhdr_enc_set_gainmap_image)(enc, &mut second, &mut params).check()?;
    }
    let bytes = owner.finish()?;
    let (actual, _, _) =
        super::jpeg_layout(std::io::Cursor::new(bytes), &mut super::Jpeg::default())
            .ok_or(tr!(LostGain))?;
    let same = |a: f32, b: f32| (a - b).abs() < 0.0005;
    if actual.apple
        || actual.use_base != meta.use_base
        || actual.base_gamut != meta.base_gamut
        || (!meta.use_base && actual.alternate_gamut != meta.alternate_gamut)
        || !actual
            .headroom
            .into_iter()
            .zip(meta.headroom)
            .all(|(a, b)| same(a, b))
        || !actual
            .params
            .into_iter()
            .zip(meta.params)
            .all(|(a, b)| (0..3).all(|i| same(a[i], b[i])))
    {
        return Err(tr!(GainMismatch).into());
    }
    out.write_all(bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_jpeg_rejects_equal_headroom_endpoints() {
        let meta = super::super::Metadata {
            params: [[0.; 4], [2.; 4], [1.; 4], [0.; 4], [0.; 4]],
            headroom: [1.0, 1.0],
            apple: false,
            use_base: true,
            base_gamut: 0.,
            alternate_gamut: 0.,
            rec709: false,
            base_managed: false,
        };
        let mut out = Vec::new();
        assert!(pack_jpeg(&mut out, b"", b"", meta).is_err());
    }

    #[test]
    fn libuhdr_encode_boundary_8192_succeeds_and_8193_fails() {
        use crate::renderer::output::ExportFormat;
        let make_bitmap = |width: u32, height: u32, codec| {
            let mut pixels = Vec::with_capacity(width as usize * height as usize * 8);
            // FP16 [1.0, 1.0, 1.0, 1.0] (0x3c00 little-endian per channel).
            let bytes = [0x00u8, 0x3c, 0x00, 0x3c, 0x00, 0x3c, 0x00, 0x3c];
            for _ in 0..(width as usize * height as usize) {
                pixels.extend_from_slice(&bytes);
            }
            Bitmap {
                format: ExportFormat::Gain(codec, false),
                width,
                height,
                pixels,
            }
        };
        for codec in [GainCodec::Jpeg, GainCodec::Heic, GainCodec::Avif] {
            let mut ok = Vec::new();
            encode(&mut ok, make_bitmap(8_192, 64, codec), codec, false)
                .unwrap_or_else(|e| panic!("{codec:?} 8192x64 failed: {e}"));
            assert!(!ok.is_empty(), "{codec:?} 8192x64 produced empty output");

            let mut err = Vec::new();
            assert!(
                encode(&mut err, make_bitmap(8_193, 64, codec), codec, false).is_err(),
                "{codec:?} 8193x64 must be rejected"
            );
        }
    }
}
