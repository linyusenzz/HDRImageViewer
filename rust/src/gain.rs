//! Gain metadata in the same log2 units as Rendering/Shaders/GainMap.hlsl.
use crate::decode::{Image, Pixels};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

pub struct Pair {
    pub base: Image,
    pub map: Image,
    pub meta: Metadata,
}

impl Pair {
    pub fn combine(base: Image, map: Image, meta: Metadata) -> Image {
        Image {
            width: base.width,
            height: base.height,
            pixels: Pixels::Gain(Box::new(Self { base, map, meta })),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Metadata {
    // min, max, gamma, base offset, alternate offset
    pub params: [[f32; 4]; 5],
    pub headroom: [f32; 2],
    pub use_base: bool,
    pub base_gamut: f32,
    pub alternate_gamut: f32,
    pub rec709: bool,
}

impl Metadata {
    fn checked(self) -> Option<Self> {
        let [a, b] = self.headroom;
        (self
            .params
            .iter()
            .flatten()
            .all(|v| v.is_finite() && v.abs() <= 64.0)
            && (0..3).all(|i| self.params[2][i] > 0.0 && self.params[0][i] <= self.params[1][i])
            && (0.0..=64.0).contains(&a)
            && (0.0..=64.0).contains(&b))
        .then_some(self)
    }

    // ISO 21496-1, after the JPEG APP2 identifier or the HEIF tmap version.
    pub fn iso(mut bytes: &[u8]) -> Option<Self> {
        let version = bytes.split_off(..4)?;
        if version[..2] != [0, 0] {
            return None;
        }
        let flags = *bytes.split_off_first()?;
        if flags & 63 != 0 {
            return None;
        }
        let mut fraction = |signed: bool| -> Option<f32> {
            let n = bytes.split_off(..4)?.try_into().ok()?;
            let d = u32::from_be_bytes(bytes.split_off(..4)?.try_into().ok()?);
            let n = if signed {
                i32::from_be_bytes(n) as f32
            } else {
                u32::from_be_bytes(n) as f32
            };
            (d != 0).then(|| n / d as f32)
        };
        let headroom = [fraction(false)?, fraction(false)?];
        let mut params = [[0.0; 4]; 5];
        for c in 0..if flags & 128 == 0 { 1 } else { 3 } {
            for (i, v) in params.iter_mut().enumerate() {
                let n = fraction(i != 2)?;
                if c == 0 {
                    v[..3].fill(n);
                } else {
                    v[c] = n;
                }
            }
        }
        Self {
            params,
            headroom,
            use_base: flags & 64 != 0,
            base_gamut: 0.0,
            alternate_gamut: 1.0,
            rec709: false,
        }
        .checked()
    }

    fn adobe(bytes: &[u8]) -> Option<Self> {
        const NS: &str = "http://ns.adobe.com/hdr-gain-map/1.0/";
        let xml = std::str::from_utf8(bytes.get(bytes.iter().position(|&b| b == b'<')?..)?).ok()?;
        let doc = roxmltree::Document::parse(xml.trim_end_matches('\0')).ok()?;
        let field = |key: &str| {
            doc.descendants().find_map(|n| {
                if let Some(v) = n.attribute((NS, key)) {
                    return Some(v.to_owned());
                }
                n.has_tag_name((NS, key)).then(|| {
                    n.descendants()
                        .filter(|n| n.is_text())
                        .filter_map(|n| n.text())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
            })
        };
        // A primary XMP packet with only Version is not reconstruction metadata.
        field("GainMapMax")?;
        let number =
            |name, default| field(name).map_or(Some(default), |s| s.trim().parse::<f32>().ok());
        let flag = |name, default| {
            field(name).map_or(default, |s| {
                s.trim().eq_ignore_ascii_case("true") || s.trim() == "1"
            })
        };
        let mut params = [[0.0; 4]; 5];
        for (row, (key, default)) in params.iter_mut().zip([
            ("GainMapMin", 0.0),
            ("GainMapMax", 1.0),
            ("Gamma", 1.0),
            ("OffsetSDR", 1.0 / 64.0),
            ("OffsetHDR", 1.0 / 64.0),
        ]) {
            let Some(values) = field(key) else {
                row[..3].fill(default);
                continue;
            };
            let channels = values
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse::<f32>())
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            match channels.as_slice() {
                [v] => row[..3].fill(*v),
                [_, _, _] => row[..3].copy_from_slice(&channels),
                _ => return None,
            }
        }
        let headroom = [
            number("HDRCapacityMin", 0.0)?,
            number("HDRCapacityMax", params[1][0])?,
        ];
        let mut result = Self {
            params,
            headroom,
            use_base: flag("UseBaseColorSpace", true),
            base_gamut: 0.0,
            alternate_gamut: 1.0,
            rec709: false,
        }
        .checked()?;
        if flag("BaseRenditionIsHDR", false) {
            result.headroom.reverse();
            result.params.swap(3, 4);
            // The same map now describes the inverse transform.
            for row in &mut result.params[..2] {
                for v in row {
                    *v = -*v;
                }
            }
        }
        Some(result)
    }
}

#[derive(Default)]
struct Header {
    candidate: bool,
    iso: Option<Metadata>,
    xmp: Option<Metadata>,
    gamut: Option<f32>,
}

fn read_byte(input: &mut impl Read) -> Option<u8> {
    let mut b = [0];
    input.read_exact(&mut b).ok()?;
    Some(b[0])
}

// Parse markers up to the first scan, so embedded EXIF thumbnails are skipped.
fn header(input: &mut impl Read) -> Option<Header> {
    let mut h = Header::default();
    if read_byte(input)? != 0xff || read_byte(input)? != 0xd8 {
        return None;
    }
    let mut data = Vec::new();
    for _ in 0..512 {
        if read_byte(input)? != 0xff {
            return None;
        }
        let mut id = read_byte(input)?;
        while id == 0xff {
            id = read_byte(input)?;
        }
        let len = u16::from_be_bytes([read_byte(input)?, read_byte(input)?]).checked_sub(2)?;
        data.resize(len as usize, 0);
        input.read_exact(&mut data).ok()?;
        match id {
            0xda => return Some(h),
            0xe1 if data.windows(12).any(|s| s == b"hdr-gain-map") => {
                h.candidate = true;
                h.xmp = h.xmp.or_else(|| Metadata::adobe(&data));
            }
            0xe2 if data.starts_with(b"MPF\0") => h.candidate = true,
            0xe2 if data.starts_with(b"ICC_PROFILE\0") => {
                let tag = String::from_utf8_lossy(&data)
                    .replace('\0', "")
                    .to_ascii_lowercase();
                h.gamut = if tag.contains("display p3") || tag.contains("dci-p3") {
                    Some(1.0)
                } else if tag.contains("2020") {
                    Some(2.0)
                } else if tag.contains("srgb") {
                    Some(0.0)
                } else {
                    h.gamut
                };
            }
            0xe2 => {
                if let Some(raw) = data.strip_prefix(b"urn:iso:std:iso:ts:21496:-1\0") {
                    h.candidate = true;
                    h.iso = h.iso.or_else(|| Metadata::iso(raw));
                }
            }
            _ => {}
        }
    }
    None
}

fn scan_end(input: &mut impl BufRead) -> Option<()> {
    loop {
        if input.skip_until(0xff).ok()? == 0 {
            return None;
        }
        let mut id = read_byte(input)?;
        while id == 0xff {
            id = read_byte(input)?;
        }
        match id {
            0xd9 => return Some(()),
            0 | 0xd0..=0xd7 => {}
            _ => {
                let len =
                    u16::from_be_bytes([read_byte(input)?, read_byte(input)?]).checked_sub(2)?;
                if std::io::copy(&mut input.take(len as u64), &mut std::io::sink()).ok()?
                    != len as u64
                {
                    return None;
                }
            }
        }
    }
}

pub fn jpeg(path: &Path) -> Option<(Metadata, Vec<u8>)> {
    const MAX: u64 = 128 * 1024 * 1024;
    let mut file = BufReader::new(File::open(path).ok()?);
    let base = header(&mut file)?;
    if !base.candidate {
        return None;
    }
    let mut limited = (&mut file).take(MAX);
    scan_end(&mut limited)?;
    for _ in 0..4 {
        // JPEG multi-picture files can include a preview before the gain map.
        let mut marker = read_byte(&mut limited)?;
        while marker == 0 {
            marker = read_byte(&mut limited)?;
        }
        if marker != 0xff || read_byte(&mut limited)? != 0xd8 {
            return None;
        }
        let start = limited.limit() + 2;
        let mut stream = std::io::Cursor::new([0xff, 0xd8]).chain(&mut limited);
        let gain = header(&mut stream)?;
        scan_end(&mut stream)?;
        if let Some(mut metadata) = gain.iso.or(gain.xmp).or(base.iso).or(base.xmp) {
            metadata.base_gamut = base.gamut.unwrap_or(0.0);
            metadata.alternate_gamut = gain.gamut.unwrap_or(1.0);
            let size = start - limited.limit();
            file.seek_relative(-(size as i64)).ok()?;
            let mut data = vec![0; size as usize];
            file.read_exact(&mut data).ok()?;
            return Some((metadata, data));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_fractions_channels_and_invalid_fields() {
        let mut bytes = vec![0, 0, 0, 0, 0x40];
        for n in [0i32, 6, -1, 4, 2, 0, 0, 0, 6, 2, 0, 0, 1, 8, 2, 0, 0] {
            bytes.extend(n.to_be_bytes());
            bytes.extend(2u32.to_be_bytes());
        }
        let mono = Metadata::iso(&bytes[..61]).unwrap();
        assert!(mono.use_base);
        assert_eq!(mono.headroom, [0.0, 3.0]);
        assert_eq!(mono.params[0], [-0.5, -0.5, -0.5, 0.0]);
        bytes[4] = 0x80;
        let rgb = Metadata::iso(&bytes).unwrap();
        assert!(!rgb.use_base);
        assert_eq!(rgb.params[1], [2.0, 3.0, 4.0, 0.0]);
        for size in 0..bytes.len() {
            assert!(Metadata::iso(&bytes[..size]).is_none());
        }
        bytes[4] |= 1;
        assert!(Metadata::iso(&bytes).is_none());
        bytes[4] = 0x80;
        bytes[9..13].fill(0);
        assert!(Metadata::iso(&bytes).is_none());
    }

    #[test]
    fn adobe_xmp_handles_scalar_and_rgb_attributes_and_rdf_sequences() {
        let packet=br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/"
            xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
            g:Gamma="2" g:OffsetSDR="0.1,0.2,0.3" g:HDRCapacityMax="4">
            <g:GainMapMax><rdf:Seq><rdf:li>1</rdf:li><rdf:li>2</rdf:li><rdf:li>3</rdf:li></rdf:Seq></g:GainMapMax>
            </x>"#;
        let m = Metadata::adobe(packet).unwrap();
        assert_eq!(m.params[1], [1.0, 2.0, 3.0, 0.0]);
        assert_eq!(m.params[2], [2.0, 2.0, 2.0, 0.0]);
        assert_eq!(m.params[3], [0.1, 0.2, 0.3, 0.0]);
        assert_eq!(m.headroom, [0.0, 4.0]);
        for value in ["0", "NaN", "1,2"] {
            let invalid = std::str::from_utf8(packet)
                .unwrap()
                .replace("Gamma=\"2\"", &format!("Gamma=\"{value}\""));
            assert!(Metadata::adobe(invalid.as_bytes()).is_none());
        }
    }

    #[test]
    fn jpeg_scan_skips_stuffed_bytes_restarts_and_progressive_headers() {
        let data = [
            0x12, 0xff, 0, 0xd9, 0xff, 0xd0, 0xff, 0xda, 0, 4, 0xff, 0xd9, 0xff, 0xd9, 0xff, 0xd8,
        ];
        let mut bytes = data.as_slice();
        scan_end(&mut bytes).unwrap();
        assert_eq!(bytes, &[0xff, 0xd8]);
        assert!(scan_end(&mut &data[..13]).is_none());
    }
}
