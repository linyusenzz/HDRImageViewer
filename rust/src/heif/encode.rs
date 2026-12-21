//! Native BT.2020 exports. The shader has already applied the transfer curve,
//! color matrix and 10-bit quantization. No temporary PNG or codec process.
use super::*;
use crate::renderer::output::Bitmap;
use std::{io::Write, mem::MaybeUninit};

mod av1;
pub use av1::avif;

#[derive(Default, Clone, Copy)]
struct PlaneMut {
    data: *mut u8,
    pitch: usize,
}

// SAFETY: caller provides three disjoint, writable, full-resolution 16-bit
// planes allocated by libavif/libheif for the same dimensions as the bitmap.
unsafe fn unpack(image: Bitmap, planes: [PlaneMut; 3]) -> Result<[u16; 2], String> {
    let width = image.width as usize;
    let height = image.height as usize;
    if !(1..=65_535).contains(&width)
        || !(1..=65_535).contains(&height)
        || width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(8))
            .is_none_or(|bytes| bytes > 1 << 30 || image.pixels.len() != bytes)
    {
        return Err(tr!(YuvSize).into());
    }
    if planes.iter().any(|p| {
        p.data.is_null()
            || p.pitch < width * 2
            || p.pitch > isize::MAX as usize / image.height as usize
    }) {
        return Err(tr!(YuvPlane).into());
    }
    // SAFETY: each plane is disjoint, writable and remains alive until the
    // scope joins. Do not assume initialized bytes or padding on the last row.
    let [y, u, v] = planes.map(|p| unsafe {
        std::slice::from_raw_parts_mut(
            p.data.cast::<MaybeUninit<u8>>(),
            p.pitch * (height - 1) + 2 * width,
        )
    });
    let pitch = planes.map(|p| p.pitch);
    let workers = crate::decode::pixel_workers(width * height);
    let (peak, luminance) = if workers == 1 {
        unpack_rows(&image.pixels, width, [y, u, v], pitch)
    } else {
        let rows = height.div_ceil(workers);
        let mut chunks = image
            .pixels
            .chunks(rows * width * 8)
            .zip(y.chunks_mut(rows * pitch[0]))
            .zip(u.chunks_mut(rows * pitch[1]))
            .zip(v.chunks_mut(rows * pitch[2]))
            .map(|(((src, y), u), v)| move || unpack_rows(src, width, [y, u, v], pitch));
        let mut first = chunks.next().unwrap();
        std::thread::scope(|scope| {
            let jobs: Vec<_> = chunks.map(|work| scope.spawn(work)).collect();
            jobs.into_iter().fold(first(), |(peak, sum), job| {
                let (other, n) = job.join().unwrap();
                (peak.max(other), sum + n)
            })
        })
    };
    let samples = u64::from(image.width) * u64::from(image.height);
    Ok([
        peak.clamp(1, 10000),
        luminance.div_ceil(100 * samples).clamp(1, 10000) as u16,
    ])
}

fn unpack_rows(
    source: &[u8],
    width: usize,
    [y, u, v]: [&mut [MaybeUninit<u8>]; 3],
    [yp, up, vp]: [usize; 3],
) -> (u16, u64) {
    let mut peak = 0;
    let mut luminance = 0u64;
    for (row, ((y, u), v)) in source
        .chunks_exact(width * 8)
        .zip(y.chunks_mut(yp).zip(u.chunks_mut(up)).zip(v.chunks_mut(vp)))
    {
        let [luma, cb, cr] = [y, u, v].map(|row| row.as_chunks_mut::<2>().0);
        for (x, px) in row.as_chunks::<8>().0.iter().enumerate() {
            let word = u64::from_le_bytes(*px);
            let [a, b, c, d] = [
                word as u16,
                (word >> 16) as u16,
                (word >> 32) as u16,
                (word >> 48) as u16,
            ];
            // Low ten bits are full-range Y, Cb and Cr. Remaining bits store
            // light levels from before PQ / HLG encoding (see Export.hlsl).
            luma[x] = (a & 1023).to_le_bytes().map(MaybeUninit::new);
            cb[x] = (b & 1023).to_le_bytes().map(MaybeUninit::new);
            cr[x] = (c & 1023).to_le_bytes().map(MaybeUninit::new);
            peak = peak.max(d & 16383);
            luminance += u64::from(a >> 10)
                | (u64::from(b >> 10) << 6)
                | (u64::from(c >> 10) << 12)
                | (u64::from(d >> 14) << 18);
        }
    }
    (peak, luminance)
}

#[repr(C)]
struct Writer {
    version: i32,
    write: unsafe extern "C" fn(Handle, *const u8, usize, Handle) -> Error,
}
struct Sink<'a> {
    out: &'a mut dyn Write,
    error: Option<String>,
}

unsafe extern "C" fn write(_: Handle, data: *const u8, len: usize, user: Handle) -> Error {
    // libheif invokes this synchronously with the borrowed Sink and chunk.
    let sink = unsafe { &mut *user.cast::<Sink>() };
    if len > 0 && sink.error.is_none() {
        let data = unsafe { std::slice::from_raw_parts(data, len) };
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink.out.write_all(data)));
        sink.error = match result {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some(tr!(HeicWrite).into()),
        };
    }
    if sink.error.is_some() {
        Error {
            code: 9,
            subcode: 5000,
            message: c"write failed".as_ptr(),
        }
    } else {
        Error {
            code: 0,
            subcode: 0,
            message: ptr::null(),
        }
    }
}

crate::native::native_api! {
    Encoder,"libheif.dll";
    heif_image_create(i32,i32,i32,i32,*mut Handle)->Error;
    heif_image_add_plane(Handle,i32,i32,i32,i32)->Error;
    heif_image_get_plane2(Handle,i32,*mut usize)->*mut u8;
    heif_nclx_color_profile_alloc()->*mut Nclx;
    heif_image_set_nclx_color_profile(Handle,*const Nclx)->Error;
    heif_image_set_content_light_level(Handle,*const [u16;2]);
    heif_context_get_encoder_for_format(Handle,i32,*mut Handle)->Error;
    heif_encoder_release(Handle);
    heif_encoder_set_lossy_quality(Handle,i32)->Error;
    heif_encoding_options_alloc()->Handle;
    heif_encoding_options_free(Handle);
    heif_context_encode_image(Handle,Handle,Handle,Handle,*mut Handle)->Error;
    heif_context_write(Handle,*mut Writer,Handle)->Error;
}

pub fn heic(out: &mut impl Write, image: Bitmap, transfer: u8) -> Result<(), String> {
    let api = Api::get()?;
    let enc = Encoder::get()?;
    let (w, h) = (image.width as i32, image.height as i32);
    // SAFETY: all opaque allocations from the pinned libheif are released
    // after their final use. Input is full-resolution YCbCr, encoder default
    // HEVC chroma subsampling and preset match heif-enc.
    unsafe {
        let ctx = Owned::new((api.heif_context_alloc)(), api.heif_context_free)?;
        let limit = image.width.max(image.height).clamp(16384, 65_535) as i32;
        (api.heif_context_set_maximum_image_size_limit)(ctx.0, limit);
        let mut raw = ptr::null_mut();
        (enc.heif_context_get_encoder_for_format)(ctx.0, 1, &mut raw).check()?;
        let encoder = Owned::new(raw, enc.heif_encoder_release)?;
        (enc.heif_encoder_set_lossy_quality)(encoder.0, 90).check()?;
        (enc.heif_image_create)(w, h, 0, 3, &mut raw).check()?;
        let input = Owned::new(raw, api.heif_image_release)?;
        let mut planes = [PlaneMut::default(); 3];
        for (i, p) in planes.iter_mut().enumerate() {
            (enc.heif_image_add_plane)(input.0, i as i32, w, h, 10).check()?;
            p.data = (enc.heif_image_get_plane2)(input.0, i as i32, &mut p.pitch);
        }
        let levels = unpack(image, planes)?;
        let profile = (enc.heif_nclx_color_profile_alloc)();
        if profile.is_null() {
            return Err(tr!(HeicProfile).into());
        }
        (*profile).primaries = 9;
        (*profile).transfer = transfer.into();
        (*profile).matrix = 9;
        (*profile).full_range = 1;
        let result = (enc.heif_image_set_nclx_color_profile)(input.0, profile);
        (api.heif_nclx_color_profile_free)(profile);
        result.check()?;
        (enc.heif_image_set_content_light_level)(input.0, &levels);
        // libheif 1.23 only inherits the input nclx when the options
        // pointer is non-null, even when every setting is the default.
        let options = Owned::new(
            (enc.heif_encoding_options_alloc)(),
            enc.heif_encoding_options_free,
        )?;
        (enc.heif_context_encode_image)(ctx.0, input.0, encoder.0, options.0, ptr::null_mut())
            .check()?;
        let mut writer = Writer { version: 1, write };
        let mut sink = Sink { out, error: None };
        let result = (enc.heif_context_write)(ctx.0, &mut writer, ptr::from_mut(&mut sink).cast());
        if let Some(e) = sink.error {
            return Err(e);
        }
        result.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::output::{Codec, ExportFormat};

    fn packed_yuv_bitmap(width: u32, height: u32, format: ExportFormat) -> Bitmap {
        // Packed 10-bit neutral gray (Y=512, Cb=512, Cr=512, peak=100 nits).
        let words: [u16; 4] = [512, 512, 512, 100];
        let pixel: [u8; 8] = words
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 8);
        for _ in 0..(width as usize * height as usize) {
            pixels.extend_from_slice(&pixel);
        }
        Bitmap {
            format,
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn unpack_respects_padded_strides_and_reduces_exact_light_levels() {
        let (width, height) = (1001usize, 1000usize);
        let pitch = [width * 2 + 1, width * 2 + 4, width * 2 + 7];
        let mut output = pitch.map(|stride| vec![0xff; height * stride]);
        let planes = std::array::from_fn(|i| PlaneMut {
            data: output[i].as_mut_ptr(),
            pitch: pitch[i],
        });
        let mut image =
            packed_yuv_bitmap(width as u32, height as u32, ExportFormat::Pq(Codec::Heic));
        let mut sum = 0u64;
        for (i, pixel) in image.pixels.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let n = (i % 900_000) as u64;
            sum += n;
            let samples = [i & 1023, (i + 1) & 1023, (i + 2) & 1023, i % 8001];
            for (c, sample) in samples.into_iter().enumerate() {
                let high = (n >> (6 * c)) as u16;
                let word = sample as u16 | (high << if c == 3 { 14 } else { 10 });
                pixel[2 * c..2 * c + 2].copy_from_slice(&word.to_le_bytes());
            }
        }
        // SAFETY: three distinct allocations, each with height * pitch bytes.
        let levels = unsafe { unpack(image, planes) }.unwrap();
        assert_eq!(
            levels,
            [8000, sum.div_ceil((width * height * 100) as u64) as u16]
        );
        for (c, plane) in output.iter().enumerate() {
            for (y, row) in plane.chunks_exact(pitch[c]).enumerate() {
                for (x, sample) in row[..2 * width].as_chunks::<2>().0.iter().enumerate() {
                    assert_eq!(
                        u16::from_le_bytes(*sample),
                        ((y * width + x + c) & 1023) as u16
                    );
                }
                assert!(row[2 * width..].iter().all(|b| *b == 0xff));
            }
        }
    }

    #[test]
    fn heic_and_avif_encode_wide_panoramas_up_to_17000() {
        for (width, height) in [(8_192, 64), (17_000, 64)] {
            let mut heic_out = Vec::new();
            heic(
                &mut heic_out,
                packed_yuv_bitmap(width, height, ExportFormat::Pq(Codec::Heic)),
                16,
            )
            .unwrap_or_else(|e| panic!("HEIC {width}x{height} failed: {e}"));
            assert!(!heic_out.is_empty());

            let mut avif_out = Vec::new();
            avif(
                &mut avif_out,
                packed_yuv_bitmap(width, height, ExportFormat::Hlg(Codec::Avif, 1000)),
                18,
            )
            .unwrap_or_else(|e| panic!("AVIF {width}x{height} failed: {e}"));
            assert!(!avif_out.is_empty());
        }
    }
}
