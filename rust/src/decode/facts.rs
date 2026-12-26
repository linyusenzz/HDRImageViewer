//! Metadata for explicit library sorts and filters. Never guess from file
//! extensions. Use the viewer's decoder for ambiguous or composite images.
use super::*;
use std::io::BufRead;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Info {
    pub pixels: u64,
    pub hdr: bool,
    pub gain: bool,
}
impl Info {
    pub fn new(width: u32, height: u32, hdr: bool, gain: bool) -> Self {
        Self {
            pixels: u64::from(width) * u64::from(height),
            hdr: hdr || gain,
            gain,
        }
    }
    fn decoded(image: &Image) -> Self {
        let hdr = match &image.pixels {
            Pixels::Rgba8(_) => false,
            Pixels::Encoded8(_, color) | Pixels::Encoded16(_, color) => color.transfer >= 2.,
            Pixels::Heif(p) => p.pq || p.hlg || p.is_linear(),
            _ => true,
        };
        Self::new(
            image.width,
            image.height,
            hdr,
            matches!(image.pixels, Pixels::Gain(_)),
        )
    }
}
fn headers(path: &Path, classify: bool) -> Option<Info> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let kind = Container::detect(file.fill_buf().ok()?);
    match kind {
        Container::Heif | Container::Avif => return crate::heif::album_info(path, classify),
        Container::Jxl | Container::Radiance | Container::Exr => return None,
        _ => {}
    }
    let worker = imaging().ok()?;
    // SAFETY: all decoder, frame and profile objects stay in this MTA.
    unsafe {
        let factory = &worker.factory;
        let decoder = factory
            .CreateDecoderFromFilename(
                &HSTRING::from(path),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        if !classify {
            return Some(Info::new(w, h, false, false));
        }
        let container = decoder.GetContainerFormat().ok()?;
        let fmt = frame.GetPixelFormat().ok()?;
        if container == GUID_ContainerFormatWmp || is_linear_format(&fmt) {
            return None;
        }
        if container == GUID_ContainerFormatJpeg
            && crate::gain::jpeg_pair(&mut file, &mut crate::gain::Jpeg::default()).is_some()
        {
            // The map might still be damaged. Verify both planes.
            return None;
        }
        let cicp = if container == GUID_ContainerFormatPng {
            color::png_tags(file).map(Color::png)
        } else {
            None
        };
        let profile = cicp.or_else(|| {
            embedded_profile(factory, &frame)
                .as_ref()
                .and_then(profile_tags)
        });
        Some(Info::new(
            w,
            h,
            profile.is_some_and(|p| p.transfer >= 2.),
            false,
        ))
    }
}
pub fn inspect(path: &Path, classify: bool, cancelled: &(dyn Fn() -> bool + Sync)) -> Option<Info> {
    if cancelled() || !crate::files::can_read_background(path) {
        return None;
    }
    if let Some(info) = headers(path, classify) {
        return Some(info);
    }
    if cancelled() || !crate::files::can_read_background(path) {
        return None;
    }
    let (image, _) = load_for_view(
        path,
        &Scratch::default(),
        &mut Origin::default(),
        None,
        cancelled,
    )
    .ok()?;
    Some(Info::decoded(&image.ready()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires HDR_VIEWER_INTEGRATION and HDR_VIEWER_HEIF_SAMPLES"]
    fn album_headers_agree_with_decoder() {
        let _worker = wic_worker();
        let dir = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
        let heif = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_HEIF_SAMPLES").unwrap());
        for path in [
            heif.join("hlg-test.heic"),
            heif.join("pq.avif"),
            dir.join("synthetic-hdr-pq-640x320.png"),
            dir.join("codecs/ultrahdr-Monochrome.jpg"),
            dir.join("codecs/gainmap-Rgb.avif"),
            dir.join("codecs/codec-Hlg.jxl"),
            dir.join("synthetic-seed.exr"),
            dir.join("codecs/linear-direct.tif"),
        ] {
            let reference = Info::decoded(&load(&path).unwrap());
            assert_eq!(
                inspect(&path, true, &|| false),
                Some(reference),
                "{}",
                path.display()
            );
            assert_eq!(
                inspect(&path, false, &|| false).unwrap().pixels,
                reference.pixels
            );
            assert!(inspect(&path, true, &|| true).is_none());
        }
    }
}
