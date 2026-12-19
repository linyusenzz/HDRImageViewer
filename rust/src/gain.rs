//! Gain metadata in the same log2 units as Rendering/Shaders/GainMap.hlsl.
mod encode;
mod icc;
use crate::apple;
use crate::decode::{Image, Pixels};
pub use encode::{encode, pack_jpeg};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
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
    pub apple: bool,
    pub base_gamut: f32,
    pub alternate_gamut: f32,
    pub rec709: bool,
    pub base_managed: bool,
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
            apple: false,
            use_base: flags & 64 != 0,
            base_gamut: 0.0,
            alternate_gamut: 1.0,
            rec709: false,
            base_managed: false,
        }
        .checked()
    }

    pub fn adobe(bytes: &[u8]) -> Option<Self> {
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
            apple: false,
            use_base: flag("UseBaseColorSpace", true),
            base_gamut: 0.0,
            alternate_gamut: 1.0,
            rec709: false,
            base_managed: false,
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

/// Marker evidence is independent of whether the secondary image decoded.
#[derive(Default, Debug, Clone, Copy)]
pub struct Jpeg {
    // False also covers a truncated or unrecognized header. Only a complete
    // primary header without EXIF can rule out an orientation tag.
    pub no_exif: bool,
    pub icc: bool,
    pub iso: bool,
    pub adobe: bool,
    pub apple: bool,
    pub span: Option<(u64, u64)>,
}

#[derive(Default)]
struct Header {
    possible_exif: bool,
    icc: bool,
    adobe: bool,
    iso_marker: bool,
    apple: bool,
    ratio: Option<f32>,
    marked: bool,
    iso: Option<Metadata>,
    xmp: Option<Metadata>,
    gamut: Option<f32>,
    rec709: bool,
}

fn read_byte(input: &mut impl Read) -> Option<u8> {
    let mut b = [0];
    input.read_exact(&mut b).ok()?;
    Some(b[0])
}

// Parse markers up to the first scan, so embedded EXIF thumbnails are skipped.
fn header(input: &mut impl Read, mut profile: Option<&mut Vec<u8>>) -> Option<Header> {
    let mut h = Header::default();
    let mut icc = icc::Profile::default();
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
        match id {
            0x01 | 0xd0..=0xd7 => continue,
            0x00 | 0xd8 | 0xd9 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes([read_byte(input)?, read_byte(input)?]).checked_sub(2)?;
        data.resize(len as usize, 0);
        input.read_exact(&mut data).ok()?;
        match id {
            0xda => {
                if let Some(color) = icc.color() {
                    h.gamut = Some(color.gamut);
                    h.rec709 = color.transfer == 1.0;
                }
                return Some(h);
            }
            0xe1 if data.starts_with(b"Exif\0\0") => {
                h.possible_exif = true;
                h.ratio = h.ratio.or_else(|| apple::maker(&data));
            }
            0xe1 => {
                // An unknown APP1 may be accepted as EXIF by WIC. Only
                // exclude the standard XMP packets from orientation queries.
                h.possible_exif |= !data.starts_with(b"http://ns.adobe.com/xap/1.0/\0")
                    && !data.starts_with(b"http://ns.adobe.com/xmp/extension/\0");
                if data.windows(12).any(|s| s == b"hdr-gain-map") {
                    h.marked = true;
                    h.adobe = true;
                    h.xmp = h.xmp.or_else(|| Metadata::adobe(&data));
                }
                if data
                    .windows(apple::AUX.len())
                    .any(|s| s.eq_ignore_ascii_case(apple::AUX))
                    || data
                        .windows(23)
                        .any(|s| s.eq_ignore_ascii_case(b"apple.com/HDRGainMap/1."))
                {
                    h.apple = true;
                    h.ratio = h.ratio.or_else(|| apple::xmp(&data));
                }
            }
            0xe2 if data.starts_with(icc::SIGNATURE) => {
                h.icc = true;
                if let Some(out) = profile.as_deref_mut() {
                    // Preserve ICC APP2 segments including their sequence numbers.
                    if out.len() + data.len() + 4 > icc::LIMIT {
                        return None;
                    }
                    out.extend_from_slice(&[0xff, 0xe2]);
                    out.extend_from_slice(&(len + 2).to_be_bytes());
                    out.extend_from_slice(&data);
                } else {
                    // The crop pass only needs the exact APP2s. jpeg_layout
                    // has already assembled and parsed both color profiles.
                    icc.add(&data[icc::SIGNATURE.len()..]);
                }
            }
            0xe2 => {
                if let Some(raw) = data.strip_prefix(b"urn:iso:std:iso:ts:21496:-1\0") {
                    h.marked = true;
                    h.iso_marker = true;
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
            0xd8 => return None, // truncated scan must not consume the next JPEG
            0 | 1 | 0xd0..=0xd7 => {}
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

fn find_soi(input: &mut impl BufRead) -> bool {
    loop {
        if input.skip_until(0xff).ok().is_none_or(|n| n == 0) {
            return false;
        }
        let Some(mut next) = read_byte(input) else {
            return false;
        };
        while next == 0xff {
            let Some(b) = read_byte(input) else {
                return false;
            };
            next = b;
        }
        if next == 0xd8 {
            return true;
        }
    }
}

pub fn jpeg_pair(mut file: impl BufRead + Seek, markers: &mut Jpeg) -> Option<(Metadata, Vec<u8>)> {
    let (meta, start, size) = jpeg_layout(&mut file, markers)?;
    markers.span = Some((start, size));
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = vec![0; size as usize];
    file.read_exact(&mut data).ok()?;
    Some((meta, data))
}

fn jpeg_layout(mut file: impl BufRead + Seek, markers: &mut Jpeg) -> Option<(Metadata, u64, u64)> {
    const MAX: u64 = 128 * 1024 * 1024;
    let base = header(&mut file, None)?;
    *markers = Jpeg {
        no_exif: !base.possible_exif,
        icc: base.icc,
        iso: base.iso_marker,
        adobe: base.adobe,
        apple: base.apple,
        span: None,
    };
    let origin = file.stream_position().ok()?;
    let mut input = (&mut file).take(MAX);
    scan_end(&mut input)?;
    let mut fallback = None;
    let mut selected = None;
    // An appended preview may itself carry a version-only XMP. Prefer
    // explicit reconstruction metadata and accept only a unique unmarked
    // image when the metadata lives on the primary.
    for index in 0..32 {
        if !find_soi(&mut input) {
            break;
        }
        let start = MAX - input.limit() - 2;
        let mut stream = std::io::Cursor::new([0xff, 0xd8]).chain(&mut input);
        let Some(gain) = header(&mut stream, None) else {
            break;
        };
        markers.iso |= gain.iso_marker;
        markers.adobe |= gain.adobe;
        markers.apple |= gain.apple;
        if scan_end(&mut stream).is_none() {
            break;
        }
        let span = (start, MAX - input.limit() - start, gain.gamut);
        if let Some(meta) = gain.iso.or(gain.xmp).or_else(|| {
            gain.apple
                .then(|| apple::metadata(base.ratio.or(gain.ratio).unwrap_or(2.0)))
        }) {
            selected = Some((span, meta));
            break;
        }
        if index == 0 || gain.marked {
            fallback = Some((span, gain.marked));
        } else if !fallback.is_some_and(|(_, marked)| marked) {
            fallback = None;
        }
    }
    let ((start, size, gamut), mut meta) = selected.or_else(|| {
        let (span, _) = fallback?;
        Some((
            span,
            base.iso.or(base.xmp).or_else(|| {
                base.apple
                    .then(|| apple::metadata(base.ratio.unwrap_or(2.0)))
            })?,
        ))
    })?;
    meta.base_gamut = base.gamut.unwrap_or(0.0);
    meta.rec709 = base.rec709;
    meta.alternate_gamut = gamut.unwrap_or(1.0);
    Some((meta, origin + start, size))
}

pub fn jpeg_profiles(path: &Path) -> Option<(Metadata, [Vec<u8>; 2])> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let (meta, start, size) = jpeg_layout(&mut file, &mut Jpeg::default())?;
    if meta.apple
        || meta.headroom[0].partial_cmp(&meta.headroom[1]) != Some(std::cmp::Ordering::Less)
    {
        return None;
    }
    let mut profiles = [Vec::new(), Vec::new()];
    file.rewind().ok()?;
    header(&mut file, Some(&mut profiles[0]))?;
    file.seek(SeekFrom::Start(start)).ok()?;
    header(&mut file.take(size), Some(&mut profiles[1]))?;
    Some((meta, profiles))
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
    fn select_marked_apple_map_after_preview_and_reject_ambiguous_fallback() {
        fn jpeg(packet: &[u8]) -> Vec<u8> {
            let mut data = vec![0xff, 0xd8, 0xff, 0xe1];
            data.extend(((packet.len() + 2) as u16).to_be_bytes());
            data.extend(packet);
            data.extend([0xff, 0xda, 0, 2, 1, 0xff, 0xd9]);
            data
        }
        let empty = jpeg(b"");
        let apple =
            jpeg(br#"<x xmlns:a="http://ns.apple.com/HDRGainMap/1.0/" a:HDRGainMapHeadroom="4"/>"#);
        let join = |images: &[&[u8]]| {
            jpeg_pair(std::io::Cursor::new(images.concat()), &mut Jpeg::default())
        };
        let (meta, bytes) = join(&[&empty, &empty, &apple]).unwrap();
        assert!(meta.apple);
        assert_eq!(meta.headroom, [0.0, 2.0]);
        assert_eq!(bytes, apple);
        let mut markers = Jpeg::default();
        jpeg_pair(
            std::io::Cursor::new([&empty[..], &empty, &apple].concat()),
            &mut markers,
        )
        .unwrap();
        assert_eq!(
            markers.span,
            Some((2 * empty.len() as u64, apple.len() as u64))
        );
        assert!(markers.apple && !markers.adobe && !markers.iso);
        assert!(join(&[&apple, &empty]).is_some());
        assert!(join(&[&apple, &empty, &empty]).is_none());
        assert!(join(&[&empty[..empty.len() - 2], &apple]).is_none());
        let marked =
            jpeg(br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:Version="1.0"/>"#);
        let real =
            jpeg(br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="3"/>"#);
        assert_eq!(join(&[&real, &marked, &real]).unwrap().1, real);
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

    #[test]
    fn jpeg_orientation_query_is_skipped_only_for_known_headers_without_exif() {
        let can_skip = |packet: &[u8], complete: bool| {
            let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1];
            bytes.extend(((packet.len() + 2) as u16).to_be_bytes());
            bytes.extend(packet);
            if complete {
                bytes.extend([0xff, 0xda, 0, 2, 1, 0xff, 0xd9]);
            }
            let mut markers = Jpeg::default();
            assert!(jpeg_pair(std::io::Cursor::new(bytes), &mut markers).is_none());
            markers.no_exif
        };
        let xmp = b"http://ns.adobe.com/xap/1.0/\0<x/>";
        assert!(can_skip(xmp, true));
        assert!(!can_skip(xmp, false));
        assert!(!can_skip(b"Exif\0\0II", true));
        assert!(!can_skip(b"unknown", true));
    }

    #[test]
    fn jpeg_pair_scans_nonzero_gap_standalone_markers_and_trailing_bytes() {
        fn jpeg(packet: &[u8]) -> Vec<u8> {
            let mut data = vec![0xff, 0xd8, 0xff, 0xe1];
            data.extend(((packet.len() + 2) as u16).to_be_bytes());
            data.extend(packet);
            data.extend([0xff, 0xda, 0, 2, 1, 0xff, 0xd9]);
            data
        }
        let empty = jpeg(b"");
        let apple =
            jpeg(br#"<x xmlns:a="http://ns.apple.com/HDRGainMap/1.0/" a:HDRGainMapHeadroom="4"/>"#);
        let marked =
            jpeg(br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:Version="1.0"/>"#);
        let real =
            jpeg(br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="3"/>"#);
        let join =
            |parts: &[&[u8]]| jpeg_pair(std::io::Cursor::new(parts.concat()), &mut Jpeg::default());

        // Non-zero inter-image padding including a leading 0xff before FF D8.
        let gap = b"MPF-PAD\xff\x00\xff";
        let mut markers = Jpeg::default();
        let (meta, bytes) = jpeg_pair(
            std::io::Cursor::new([empty.as_slice(), gap.as_slice(), apple.as_slice()].concat()),
            &mut markers,
        )
        .unwrap();
        assert!(meta.apple);
        assert_eq!(bytes, apple);
        assert_eq!(
            markers.span,
            Some(((empty.len() + gap.len()) as u64, apple.len() as u64))
        );

        // Trailing EOF/padding/non-JPEG bytes must preserve an unmarked gain map.
        for trailer in [b"\0\0".as_slice(), b"\xff", b"trailing-bytes"] {
            let (meta, bytes) = join(&[&apple, &empty, trailer]).unwrap();
            assert!(meta.apple);
            assert_eq!(bytes, empty);
        }

        // Corrupt trailing JPEG after a marked gain map preserves the marked candidate.
        for trailer in [
            b"\xff\xd8\xff\xe1\x00\x01".as_slice(),
            &empty[..empty.len() - 2],
        ] {
            let (_, bytes) = join(&[&real, &marked, trailer]).unwrap();
            assert_eq!(bytes, marked);
        }

        // Standalone markers (TEM 0x01 and RST0/RST7 0xD0/0xD7) carry no length field.
        let packet = br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="3"/>"#;
        let mut standalone = vec![0xff, 0xd8, 0xff, 0x01, 0xff, 0xd0, 0xff, 0xd7, 0xff, 0xe1];
        standalone.extend(((packet.len() + 2) as u16).to_be_bytes());
        standalone.extend(packet);
        standalone.extend([0xff, 0xda, 0, 2, 1, 0xff, 0xd9]);
        let (meta, bytes) = join(&[&empty, &standalone]).unwrap();
        assert_eq!(meta.params[1], [3.0, 3.0, 3.0, 0.0]);
        assert_eq!(bytes, standalone);
    }

    #[test]
    fn jpeg_profiles_requires_strictly_increasing_headroom() {
        fn jpeg(packet: &[u8]) -> Vec<u8> {
            let mut data = vec![0xff, 0xd8, 0xff, 0xe1];
            data.extend(((packet.len() + 2) as u16).to_be_bytes());
            data.extend(packet);
            data.extend([0xff, 0xda, 0, 2, 1, 0xff, 0xd9]);
            data
        }
        let empty = jpeg(b"");
        let path =
            std::env::temp_dir().join(format!("hdr-gain-headroom-{}.jpg", std::process::id()));
        let equal = jpeg(
            br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="2" g:HDRCapacityMin="1" g:HDRCapacityMax="1"/>"#,
        );
        std::fs::write(&path, [empty.as_slice(), equal.as_slice()].concat()).unwrap();
        let equal_result = jpeg_profiles(&path);

        let inverted = jpeg(
            br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="2" g:BaseRenditionIsHDR="True"/>"#,
        );
        std::fs::write(&path, [empty.as_slice(), inverted.as_slice()].concat()).unwrap();
        let inverted_result = jpeg_profiles(&path);

        let valid = jpeg(
            br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="2" g:HDRCapacityMin="0" g:HDRCapacityMax="2"/>"#,
        );
        std::fs::write(&path, [empty.as_slice(), valid.as_slice()].concat()).unwrap();
        let valid_result = jpeg_profiles(&path);

        std::fs::remove_file(&path).unwrap();
        assert!(equal_result.is_none());
        assert!(inverted_result.is_none());
        assert!(valid_result.is_some());
    }
}
