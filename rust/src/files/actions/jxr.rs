//! Match the release WIC JPEG XR encoder and reject 8-bit fallback.
use super::*;
use windows::Win32::{
    Foundation::{E_FAIL, E_UNEXPECTED},
    Graphics::Imaging::*,
    System::Com::{IStream, STREAM_SEEK_SET, StructuredStorage::CreateStreamOnHGlobal},
};

fn compressed(image: Bitmap) -> WinResult<IStream> {
    // SAFETY: caller holds the COM apartment. WIC only borrows the pixels
    // during WritePixels. The stream owns and frees its backing allocation.
    unsafe {
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)?;
        let enc = factory.CreateEncoder(&GUID_ContainerFormatWmp, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut opts) = (None, None);
        enc.CreateNewFrame(&mut frame, &mut opts)?;
        let frame = frame.ok_or(E_UNEXPECTED)?;
        frame.Initialize(opts.as_ref())?;
        frame.SetSize(image.width, image.height)?;
        frame.SetResolution(96., 96.)?;
        let mut format = GUID_WICPixelFormat64bppRGBAHalf;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat64bppRGBAHalf {
            return Err(E_FAIL.into());
        }
        frame.WritePixels(image.height, image.width * 8, &image.pixels)?;
        frame.Commit()?;
        enc.Commit()?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        Ok(stream)
    }
}

pub(super) fn write(out: &mut impl Write, image: Bitmap) -> Result<(), String> {
    let _apt = Apartment::enter().map_err(|e| e.to_string())?;
    let stream =
        compressed(image).map_err(|e| format!("JPEG XR · FP16 · {} ({e})", tr!(EncodeFailed)))?;
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let mut read = 0;
        // SAFETY: the writable slice covers cb bytes, and the stream is local.
        unsafe {
            stream
                .Read(
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    Some(&mut read),
                )
                .ok()
                .map_err(|e| e.to_string())?;
        }
        if read == 0 {
            return Ok(());
        }
        out.write_all(&buffer[..read as usize])
            .map_err(|e| e.to_string())?;
    }
}
