//! Encode the GPU's BT.2020 codes in process with the release cjxl settings.
use super::*;
use crate::renderer::output::Bitmap;
use std::io::Write;

crate::native::native_api! {
    Encoder, "libjxl.dll";
    JxlEncoderCreate(Handle)->Handle;
    JxlEncoderDestroy(Handle);
    JxlEncoderSetParallelRunner(Handle,Runner,Handle)->i32;
    JxlEncoderInitBasicInfo(*mut Info);
    JxlEncoderSetBasicInfo(Handle,*const Info)->i32;
    JxlEncoderSetColorEncoding(Handle,*const Profile)->i32;
    JxlEncoderFrameSettingsCreate(Handle,Handle)->Handle;
    JxlEncoderFrameSettingsSetOption(Handle,i32,i64)->i32;
    JxlEncoderSetFrameDistance(Handle,f32)->i32;
    JxlEncoderAddImageFrame(Handle,*const Format,*const u8,usize)->i32;
    JxlEncoderCloseInput(Handle);
    JxlEncoderProcessOutput(Handle,*mut *mut u8,*mut usize)->i32;
    JxlEncoderGetError(Handle)->i32;
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn compact_pairs(bytes: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let mask = _mm_setr_epi8(0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12, 13, -1, -1, -1, -1);
    let ptr = bytes.as_mut_ptr();
    let pairs = bytes.len() / 16;
    for i in 0..pairs {
        // SAFETY: read both pixels before storing. Even the four trailing
        // bytes of each store finish at or before the end of this input pair,
        // so the next unread pixel and the odd tail stay intact.
        unsafe {
            let pair = _mm_loadu_si128(ptr.add(i * 16).cast());
            _mm_storeu_si128(ptr.add(i * 12).cast(), _mm_shuffle_epi8(pair, mask));
        }
    }
    pairs * 2
}

fn compact(bytes: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    let first = if std::is_x86_feature_detected!("ssse3") {
        // SAFETY: feature above is checked at runtime.
        unsafe { compact_pairs(bytes) }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let first = 0;
    for i in first..bytes.len() / 8 {
        bytes.copy_within(i * 8..i * 8 + 6, i * 6);
    }
}

pub fn encode(out: &mut impl Write, mut image: Bitmap, transfer: u8) -> Result<(), String> {
    let api = Encoder::get()?;
    let t = Threads::get()?;
    let count = image.width as usize * image.height as usize;
    let size = count.checked_mul(8).ok_or(tr!(JxlLength))?;
    compact(image.pixels.get_mut(..size).ok_or(tr!(JxlLength))?);
    let pool = runner::Lease::acquire(t, false).ok_or(tr!(JxlThreads))?;
    // SAFETY: runner outlives encoder and its borrowed frame settings. libjxl
    // copies the interleaved frame on AddImageFrame. The profile describes
    // the source and desired output, allowing standard lossy XYB coding.
    unsafe {
        let raw = (api.JxlEncoderCreate)(ptr::null_mut());
        if raw.is_null() {
            return Err(tr!(JxlEncoder).into());
        }
        let _encoder = Owned(raw, api.JxlEncoderDestroy);
        let check = |code: i32| {
            if code == 0 {
                Ok(())
            } else {
                Err(format!(
                    "JPEG XL · {} ({})",
                    tr!(EncodeFailed),
                    (api.JxlEncoderGetError)(raw)
                ))
            }
        };
        check((api.JxlEncoderSetParallelRunner)(
            raw,
            t.JxlThreadParallelRunner,
            pool.raw(),
        ))?;
        let mut info = Info::default();
        (api.JxlEncoderInitBasicInfo)(&mut info);
        info.width = image.width;
        info.height = image.height;
        info.bits = 16;
        info.original = 0;
        check((api.JxlEncoderSetBasicInfo)(raw, &info))?;
        let profile = Profile {
            white: 1,
            primaries: 9,
            transfer: transfer.into(),
            intent: 1,
            ..Default::default()
        };
        check((api.JxlEncoderSetColorEncoding)(raw, &profile))?;
        let frame = (api.JxlEncoderFrameSettingsCreate)(raw, ptr::null_mut());
        if frame.is_null() {
            return Err(tr!(JxlFrame).into());
        }
        check((api.JxlEncoderFrameSettingsSetOption)(frame, 0, 7))?;
        check((api.JxlEncoderSetFrameDistance)(frame, 1.))?;
        let format = Format {
            channels: 3,
            kind: U16,
            endianness: 1,
            align: 0,
        };
        check((api.JxlEncoderAddImageFrame)(
            frame,
            &format,
            image.pixels.as_ptr(),
            count * 6,
        ))?;
        drop(image);
        (api.JxlEncoderCloseInput)(raw);
        const CHUNK: usize = 256 * 1024;
        let mut buffer = Vec::<u8>::with_capacity(CHUNK);
        loop {
            buffer.clear();
            let mut next = buffer.as_mut_ptr();
            let mut left = CHUNK;
            let status = (api.JxlEncoderProcessOutput)(raw, &mut next, &mut left);
            if status != 0 && status != 2 {
                return check(status);
            }
            if left > CHUNK || (left == CHUNK && status == 2) {
                return Err(tr!(JxlEmpty).into());
            }
            // Success and NEED_MORE_OUTPUT report the unwritten tail.
            buffer.set_len(CHUNK - left);
            out.write_all(&buffer).map_err(|e| e.to_string())?;
            if status == 0 {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_rgb16_matches_each_source_channel_including_odd_tails() {
        for count in [0, 1, 2, 3, 4, 31, 128, 1025] {
            let mut bytes: Vec<_> = (0..count * 8).map(|i| i as u8).collect();
            let expected: Vec<_> = bytes
                .as_chunks::<8>()
                .0
                .iter()
                .flat_map(|p| &p[..6])
                .copied()
                .collect();
            compact(&mut bytes);
            assert_eq!(bytes[..count * 6], expected);
        }
    }
}
