//! Sniff the container on the decoder worker, never while listing a folder.
//! An extension is only a fallback for unrecognised signatures.
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Container {
    #[default]
    Unknown,
    Jpeg,
    Png,
    Bmp,
    Gif,
    WebP,
    Tiff,
    JpegXr,
    Heif,
    Avif,
    Jxl,
    Exr,
    Radiance,
}

impl Container {
    // Match FileSignatureProbe's bounded lookahead, including compatible
    // brands. Never interpret the minor version or a later box as a brand.
    pub fn detect(bytes: &[u8]) -> Self {
        let bytes = &bytes[..bytes.len().min(512)];
        match bytes {
            [0xff, 0xd8, ..] => Self::Jpeg,
            [0xff, 0x0a, ..] => Self::Jxl,
            [0x76, 0x2f, 0x31, 1, ..] => Self::Exr,
            [b'I', b'I', 0xbc, 0 | 1, ..] => Self::JpegXr,
            [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => Self::Tiff,
            _ if bytes.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") => Self::Jxl,
            _ if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Self::Png,
            _ if bytes.starts_with(b"BM") => Self::Bmp,
            _ if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => Self::Gif,
            _ if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => Self::WebP,
            _ if bytes.get(4..8) == Some(b"ftyp") => Self::ftyp(bytes),
            _ if radiance(bytes) => Self::Radiance,
            _ => Self::Unknown,
        }
    }

    fn ftyp(bytes: &[u8]) -> Self {
        let size = u32::from_be_bytes(bytes[..4].try_into().unwrap());
        let (offset, end) = match size {
            0 => (8, bytes.len()),
            1 if bytes.len() >= 16 => {
                let long = u64::from_be_bytes(bytes[8..16].try_into().unwrap());
                (16, long.min(bytes.len() as u64) as usize)
            }
            _ => (8, (size as usize).min(bytes.len())),
        };
        if end < offset + 8 {
            return Self::Unknown;
        }
        let mut kind = Self::Unknown;
        for (i, brand) in bytes[offset..end].as_chunks::<4>().0.iter().enumerate() {
            if i == 1 {
                continue;
            }
            match &brand.map(|c| c.to_ascii_lowercase()) {
                b"avif" | b"avis" => return Self::Avif,
                b"heic" | b"heix" | b"hevc" | b"hevx" | b"heif" | b"heim" | b"heis" | b"mif1"
                | b"msf1" => kind = Self::Heif,
                _ => (),
            }
        }
        kind
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Jpeg => &["JPEG", "JPG", "JPE"],
            Self::Png => &["PNG"],
            Self::Bmp => &["BMP"],
            Self::Gif => &["GIF"],
            Self::WebP => &["WEBP"],
            Self::Tiff => &["TIFF", "TIF"],
            Self::JpegXr => &["JXR", "HDP", "WDP"],
            Self::Heif => &["HEIF", "HEIC"],
            Self::Avif => &["AVIF"],
            Self::Jxl => &["JXL"],
            Self::Exr => &["EXR"],
            Self::Radiance => &["HDR", "RGBE"],
            Self::Unknown => &[],
        }
    }

    pub fn from_extension(path: &Path) -> Self {
        let Some(ext) = path.extension() else {
            return Self::Unknown;
        };
        [
            Self::Png,
            Self::Jpeg,
            Self::Heif,
            Self::Avif,
            Self::Jxl,
            Self::Exr,
            Self::Radiance,
            Self::Tiff,
            Self::WebP,
            Self::JpegXr,
            Self::Gif,
            Self::Bmp,
        ]
        .into_iter()
        .find(|k| k.extensions().iter().any(|s| ext.eq_ignore_ascii_case(s)))
        .unwrap_or_default()
    }

    pub fn common_wic(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Bmp | Self::Gif)
    }

    pub fn description(self, path: &Path) -> (String, String) {
        let ext = path.extension().unwrap_or_default();
        let aliases = self.extensions();
        let label = if let Some(name) = aliases
            .iter()
            .find(|s| ext.eq_ignore_ascii_case(s))
            .or(aliases.first())
        {
            (*name).to_owned()
        } else {
            ext.to_string_lossy().to_ascii_uppercase()
        };
        let decoder = match self {
            Self::Heif | Self::Avif => "libheif".into(),
            Self::Jxl => "libjxl".into(),
            Self::Exr => "OpenEXR".into(),
            Self::Radiance => "Radiance".into(),
            _ => format!("WIC {label}"),
        };
        (label, decoder)
    }
}

fn radiance(bytes: &[u8]) -> bool {
    let starts = |s: &[u8]| {
        bytes
            .get(..s.len())
            .is_some_and(|v| v.eq_ignore_ascii_case(s))
    };
    const RGBE: &[u8] = b"FORMAT=32-bit_rle_rgbe";
    const XYZE: &[u8] = b"FORMAT=32-bit_rle_xyze";
    let format = |s: &[u8]| s.eq_ignore_ascii_case(RGBE) || s.eq_ignore_ascii_case(XYZE);
    starts(b"#?RADIANCE")
        || starts(b"#?RGBE")
        || bytes.get(..RGBE.len()).is_some_and(format)
        || (bytes.starts_with(b"#?") && bytes.windows(RGBE.len()).any(format))
}

#[cfg(test)]
mod tests {
    use super::Container::*;
    use super::*;

    #[test]
    fn header_detection_checks_codecs_and_short_inputs() {
        for (signature, expected) in [
            (&b"\xff\xd8"[..], Jpeg),
            (b"\xff\x0a", Jxl),
            (b"\0\0\0\x0cJXL \r\n\x87\n", Jxl),
            (b"\x76\x2f\x31\x01", Exr),
            (b"\x89PNG\r\n\x1a\n", Png),
            (b"GIF89a", Gif),
            (b"BM", Bmp),
            (b"RIFFabcdWEBP", WebP),
            (b"MM\0*", Tiff),
            (b"II\xbc\x01", JpegXr),
            (b"#?rAdIaNcE", Radiance),
            (b"#?RGBE", Radiance),
            (b"FORMAT=32-bit_rle_rgbe", Radiance),
            (b"#?x\nFORMAT=32-bit_rle_xyze", Radiance),
        ] {
            assert_eq!(Container::detect(signature), expected);
            for i in 0..signature.len() {
                assert_eq!(
                    Container::detect(&signature[..i]),
                    Unknown,
                    "{signature:?}/{i}"
                );
            }
        }
        let mut header = b"#?x".to_vec();
        header.resize(500, b' ');
        header.extend(b"FORMAT=32-bit_rle_rgbe");
        assert_eq!(Container::detect(&header), Unknown);
    }

    #[test]
    fn compatible_brands_cannot_escape_the_ftyp_box() {
        for (bytes, expected) in [
            (&b"\0\0\0\x10ftypheix0000"[..], Heif),
            (b"\0\0\0\x14ftypmif1\0\0\0\0AVIF", Avif),
            (b"\0\0\0\x10ftypisomavifheic", Unknown),
            (b"\0\0\0\0ftypheic0000", Heif),
            (b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x1cmif10000avis", Avif),
            (b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x17avif0000", Unknown),
            (b"\0\0\0\x0cftypheic0000", Unknown),
            (b"\0\0\0\x18ftypisomheifabc", Unknown),
            (b"\xff\xff\xff\xffftypisom0000HEIF", Heif),
        ] {
            assert_eq!(Container::detect(bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn labels_keep_valid_aliases_and_use_the_real_codec_on_mismatch() {
        for ext in ["jpg", "jPeG", "JPE"] {
            let path = format!("图.{ext}");
            let (format, decoder) = Jpeg.description(Path::new(&path));
            assert_eq!(format, ext.to_ascii_uppercase());
            assert_eq!(decoder, format!("WIC {format}"));
        }
        assert_eq!(
            Jxl.description(Path::new("图.png")),
            ("JXL".into(), "libjxl".into())
        );
        assert!(!Jxl.common_wic());
        assert!(Jpeg.common_wic());
    }
}
