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

pub fn encode(out: &mut impl Write, mut image: Bitmap, transfer: u8) -> Result<(), String> {
    let api = Encoder::get()?;
    let t = Threads::get()?;
    let threads = std::thread::available_parallelism()
        .map_or(2, usize::from)
        .min(12);
    // Compact RGBA to RGB in the original buffer. No alpha is declared.
    let count = image.width as usize * image.height as usize;
    for i in 0..count {
        image.pixels.copy_within(i * 8..i * 8 + 6, i * 6);
    }
    // SAFETY: runner outlives encoder and its borrowed frame settings. libjxl
    // copies the interleaved frame on AddImageFrame. The profile describes
    // the source and desired output, allowing standard lossy XYB coding.
    unsafe {
        let pool = (t.JxlThreadParallelRunnerCreate)(ptr::null_mut(), threads);
        if pool.is_null() {
            return Err(tr!(JxlThreads).into());
        }
        let pool = Owned(pool, t.JxlThreadParallelRunnerDestroy);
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
            pool.0,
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
        let mut buffer = vec![0; 256 * 1024];
        loop {
            let mut next = buffer.as_mut_ptr();
            let mut left = buffer.len();
            let status = (api.JxlEncoderProcessOutput)(raw, &mut next, &mut left);
            if left >= buffer.len() && status == 2 {
                return Err(tr!(JxlEmpty).into());
            }
            out.write_all(&buffer[..buffer.len() - left])
                .map_err(|e| e.to_string())?;
            if status != 2 {
                return check(status);
            }
        }
    }
}
