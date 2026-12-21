//! Gain metadata in the same log2 units as Rendering/Shaders/GainMap.hlsl.
mod encode;
mod icc;
mod mpf;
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
            has_alpha: base.has_alpha,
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
        let xml = std::str::from_utf8(bytes.get(bytes.iter().position(|&b| b == b'<')?..)?).ok()?;
        Self::xmp(xml)
    }

    pub(super) fn xmp(xml: &str) -> Option<Self> {
        use std::{borrow::Cow, collections::HashMap};
        const ISO: &str = "http://ns.iso.org/iso21496-1/1.0/";
        const ADOBE: &str = "http://ns.adobe.com/hdr-gain-map/1.0/";
        const KEYS: &[&str] = &[
            "GainMapMin",
            "GainMapMax",
            "Gamma",
            "OffsetSDR",
            "OffsetSdr",
            "OffsetHDR",
            "OffsetHdr",
            "HDRCapacityMin",
            "HdrCapacityMin",
            "HDRCapacityMax",
            "HdrCapacityMax",
            "UseBaseColorSpace",
            "BaseRenditionIsHDR",
            "BaseRenditionIsHdr",
        ];
        let doc = roxmltree::Document::parse(xml.trim_end_matches('\0')).ok()?;
        // Keep the first occurrence of each spelling. ISO takes precedence,
        // but never combine partial fields from different namespaces.
        let mut fields: [HashMap<&str, Cow<'_, str>>; 2] = Default::default();
        let mut open = Vec::<(usize, usize, &str)>::new();
        for node in doc.descendants() {
            while open
                .last()
                .is_some_and(|(end, ..)| node.range().start >= *end)
            {
                open.pop();
            }
            if node.is_text() {
                for &(_, ns, key) in &open {
                    let value = fields[ns].get_mut(key).unwrap().to_mut();
                    if !value.is_empty() {
                        value.push(' ');
                    }
                    value.push_str(node.text()?);
                }
                continue;
            }
            let field = |ns, key| match ns {
                Some(ISO) if KEYS.contains(&key) => Some(0),
                Some(ADOBE) if KEYS.contains(&key) => Some(1),
                _ => None,
            };
            for attr in node.attributes() {
                if let Some(ns) = field(attr.namespace(), attr.name()) {
                    fields[ns]
                        .entry(attr.name())
                        .or_insert(Cow::Borrowed(attr.value()));
                }
            }
            let tag = node.tag_name();
            if let Some(ns) = field(tag.namespace(), tag.name())
                && let std::collections::hash_map::Entry::Vacant(entry) =
                    fields[ns].entry(tag.name())
            {
                entry.insert(Cow::Borrowed(""));
                open.push((node.range().end, ns, tag.name()));
            }
        }
        fields.iter().find_map(|values| {
            Self::from_fields(|keys| keys.iter().find_map(|&k| values.get(k).map(|v| v.as_ref())))
        })
    }

    fn from_fields<'a>(field: impl Fn(&[&str]) -> Option<&'a str>) -> Option<Self> {
        // A primary XMP packet with only Version is not reconstruction metadata.
        field(&["GainMapMax"])?;
        let number = |name: &[&str], default| {
            field(name).map_or(Some(default), |s| s.trim().parse::<f32>().ok())
        };
        let flag = |name: &[&str], default| {
            field(name).map_or(default, |s| {
                s.trim().eq_ignore_ascii_case("true") || s.trim() == "1"
            })
        };
        let mut params = [[0.0; 4]; 5];
        for (row, (key, default)) in params.iter_mut().zip([
            (&["GainMapMin"][..], 0.0),
            (&["GainMapMax"], 1.0),
            (&["Gamma"], 1.0),
            (&["OffsetSDR", "OffsetSdr"], 1.0 / 64.0),
            (&["OffsetHDR", "OffsetHdr"], 1.0 / 64.0),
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
            number(&["HDRCapacityMin", "HdrCapacityMin"], 0.0)?,
            number(&["HDRCapacityMax", "HdrCapacityMax"], params[1][0])?,
        ];
        let mut result = Self {
            params,
            headroom,
            apple: false,
            use_base: flag(&["UseBaseColorSpace"], true),
            base_gamut: 0.0,
            alternate_gamut: 1.0,
            rec709: false,
            base_managed: false,
        }
        .checked()?;
        if flag(&["BaseRenditionIsHDR", "BaseRenditionIsHdr"], false) {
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
    index: Option<mpf::Index>,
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
    let mut pos = 2u64;
    for _ in 0..512 {
        if read_byte(input)? != 0xff {
            return None;
        }
        let mut id = read_byte(input)?;
        pos += 2;
        while id == 0xff {
            id = read_byte(input)?;
            pos += 1;
        }
        match id {
            0x01 | 0xd0..=0xd7 => continue,
            0x00 | 0xd8 | 0xd9 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes([read_byte(input)?, read_byte(input)?]).checked_sub(2)?;
        data.resize(len as usize, 0);
        input.read_exact(&mut data).ok()?;
        pos += u64::from(len) + 2;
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
                let adobe = data.windows(12).any(|s| s == b"hdr-gain-map");
                let iso = data.windows(10).any(|s| s == b"iso21496-1");
                if adobe || iso {
                    h.marked = true;
                    h.adobe |= adobe;
                    h.iso_marker |= iso;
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
                }
                icc.add(&data[icc::SIGNATURE.len()..]);
            }
            0xe2 if data.starts_with(b"MPF\0") && h.index.is_none() => {
                // MP offsets are relative to the TIFF header, after the signature.
                h.index = mpf::parse(&data[4..], pos - u64::from(len) + 4);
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

// Scan whole entropy chunks. Only marker lengths straddling buffers need
// extra reads. A run of fill bytes may itself span several buffers.
fn scan(input: &mut impl BufRead, mut capture: Option<&mut Vec<u8>>, soi: bool) -> Option<()> {
    let mut marker = false;
    let mut skip = 0;
    loop {
        let bytes = input.fill_buf().ok()?;
        if bytes.is_empty() {
            return None;
        }
        let mut used = bytes.len().min(skip);
        skip -= used;
        let mut found = None;
        while used < bytes.len() {
            if !marker {
                let Some(pos) = bytes[used..].iter().position(|&b| b == 0xff) else {
                    used = bytes.len();
                    break;
                };
                used += pos + 1;
                marker = true;
            }
            while bytes.get(used) == Some(&0xff) {
                used += 1;
            }
            let Some(&id) = bytes.get(used) else { break };
            used += 1;
            marker = false;
            if (soi && id == 0xd8) || (!soi && !matches!(id, 0 | 1 | 0xd0..=0xd7)) {
                found = Some(id);
                break;
            }
        }
        if let Some(out) = &mut capture {
            out.extend_from_slice(&bytes[..used]);
        }
        input.consume(used);
        match found {
            None => {}
            Some(0xd8) => return soi.then_some(()),
            Some(0xd9) => return Some(()),
            Some(_) => {
                let mut len = [0; 2];
                input.read_exact(&mut len).ok()?;
                if let Some(out) = &mut capture {
                    out.extend_from_slice(&len);
                }
                skip = usize::from(u16::from_be_bytes(len).checked_sub(2)?);
            }
        }
    }
}

fn scan_end(input: &mut impl BufRead) -> Option<()> {
    scan(input, None, false)
}

fn find_soi(input: &mut impl BufRead) -> bool {
    scan(input, None, true).is_some()
}

struct Capture<'a, R>(R, &'a mut Vec<u8>);
impl<R: Read> Read for Capture<'_, R> {
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(output)?;
        self.1.extend_from_slice(&output[..n]);
        Ok(n)
    }
}

const MAX_SCAN: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Keep {
    Layout,
    Bytes,
    Profiles,
}

struct Candidate {
    start: u64,
    size: u64,
    gamut: Option<f32>,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Selection {
    marked: bool,
    candidate: Option<(Metadata, Candidate)>,
}

impl Selection {
    // Prefer explicit reconstruction metadata. If metadata lives on the
    // primary, an unmarked fallback must be the only appended JPEG.
    fn consider(&mut self, base: &Header, gain: &Header, image: Candidate, first: bool) -> bool {
        let ratio = base.ratio.or(gain.ratio).unwrap_or(2.0);
        if let Some(meta) = gain
            .iso
            .or(gain.xmp)
            .or_else(|| gain.apple.then(|| apple::metadata(ratio)))
        {
            self.candidate = Some((meta, image));
            return true;
        }
        if first || gain.marked {
            self.marked = gain.marked;
            let meta = base.iso.or(base.xmp).or_else(|| {
                base.apple
                    .then(|| apple::metadata(base.ratio.unwrap_or(2.0)))
            });
            self.candidate = meta.map(|m| (m, image));
        } else if !self.marked {
            self.candidate = None;
        }
        false
    }
}

fn appended(
    file: &mut (impl BufRead + Seek),
    base: &Header,
    markers: &mut Jpeg,
    keep: Keep,
    origin: u64,
    index: Option<&mpf::Index>,
) -> Option<Selection> {
    let mut choice = Selection::default();
    let mut position = 0;
    if let Some(index) = index {
        // Check the primary boundary without scanning its compressed payload.
        if index.primary < origin + 2 {
            return None;
        }
        file.seek(SeekFrom::Start(index.primary - 2)).ok()?;
        let mut eoi = [0; 2];
        file.read_exact(&mut eoi).ok()?;
        if eoi != [0xff, 0xd9] {
            return None;
        }
        position = index.primary;
    }
    let mut input = file.take(MAX_SCAN);
    if index.is_none() {
        scan_end(&mut input)?;
    }
    for i in 0..32 {
        let start = if let Some(index) = index {
            let Some(&(start, size)) = index.images.get(i) else {
                break;
            };
            if start != position {
                input.get_mut().seek(SeekFrom::Start(start)).ok()?;
            }
            position = start + size;
            input.set_limit(size);
            start
        } else {
            if !find_soi(&mut input) {
                break;
            }
            origin + MAX_SCAN - input.limit() - 2
        };
        // Only sequential scanning has already consumed the SOI.
        let prefix: &[u8] = if index.is_none() { &[0xff, 0xd8] } else { &[] };
        let before = input.limit() + prefix.len() as u64;
        let mut stream = prefix.chain(&mut input);
        let mut bytes = Vec::new();
        let gain = match keep {
            Keep::Layout => header(&mut stream, None),
            Keep::Profiles => header(&mut stream, Some(&mut bytes)),
            Keep::Bytes => header(&mut Capture(stream, &mut bytes), None),
        };
        let Some(gain) = gain else {
            return index.is_none().then_some(choice);
        };
        markers.iso |= gain.iso_marker;
        markers.adobe |= gain.adobe;
        markers.apple |= gain.apple;
        let capture = matches!(keep, Keep::Bytes)
            && (gain.iso.is_some()
                || gain.xmp.is_some()
                || gain.apple
                || ((i == 0 || gain.marked)
                    && (base.iso.is_some() || base.xmp.is_some() || base.apple)));
        // Verify the exact secondary EOI while consuming the payload. An
        // oversized MP entry may also end with FF D9 after a second JPEG.
        if scan(&mut input, capture.then_some(&mut bytes), false).is_none() {
            return index.is_none().then_some(choice);
        }
        if index.is_some() && input.limit() != 0 {
            return None;
        }
        let image = Candidate {
            start,
            size: before - input.limit(),
            gamut: gain.gamut,
            bytes,
        };
        if choice.consider(base, &gain, image, i == 0) {
            break;
        }
    }
    Some(choice)
}

fn locate(
    mut file: impl BufRead + Seek,
    markers: &mut Jpeg,
    keep: Keep,
    profile: Option<&mut Vec<u8>>,
) -> Option<(Metadata, Vec<u8>)> {
    let base = header(&mut file, profile)?;
    *markers = Jpeg {
        no_exif: !base.possible_exif,
        icc: base.icc,
        iso: base.iso_marker,
        adobe: base.adobe,
        apple: base.apple,
        span: None,
    };
    let origin = file.stream_position().ok()?;
    let mut trial = *markers;
    let indexed = base
        .index
        .as_ref()
        .and_then(|index| appended(&mut file, &base, &mut trial, keep, origin, Some(index)));
    let choice = if let Some(choice) = indexed {
        *markers = trial;
        choice
    } else {
        if base.index.is_some() {
            file.seek(SeekFrom::Start(origin)).ok()?;
        }
        appended(&mut file, &base, markers, keep, origin, None)?
    };
    let (mut meta, image) = choice.candidate?;
    markers.span = Some((image.start, image.size));
    meta.base_gamut = base.gamut.unwrap_or(0.0);
    meta.rec709 = base.rec709;
    meta.alternate_gamut = image.gamut.unwrap_or(1.0);
    Some((meta, image.bytes))
}

pub fn jpeg_pair(file: impl BufRead + Seek, markers: &mut Jpeg) -> Option<(Metadata, Vec<u8>)> {
    locate(file, markers, Keep::Bytes, None)
}

fn jpeg_layout(file: impl BufRead + Seek, markers: &mut Jpeg) -> Option<(Metadata, u64, u64)> {
    let (meta, _) = locate(file, markers, Keep::Layout, None)?;
    let (start, size) = markers.span?;
    Some((meta, start, size))
}

pub fn jpeg_profiles(path: &Path) -> Option<(Metadata, [Vec<u8>; 2])> {
    let file = BufReader::with_capacity(64 << 10, File::open(path).ok()?);
    let mut primary = Vec::new();
    let (meta, map) = locate(
        file,
        &mut Jpeg::default(),
        Keep::Profiles,
        Some(&mut primary),
    )?;
    if meta.apple
        || meta.headroom[0].partial_cmp(&meta.headroom[1]) != Some(std::cmp::Ordering::Less)
    {
        return None;
    }
    Some((meta, [primary, map]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_prefers_iso_and_never_mixes_partial_namespaces() {
        let packet = br#"<x xmlns:a="http://ns.adobe.com/hdr-gain-map/1.0/"
            xmlns:i="http://ns.iso.org/iso21496-1/1.0/"
            a:GainMapMax="5" a:Gamma="3" i:GainMapMax="2" i:OffsetSdr="0.4"
            i:OffsetSDR="0.25" i:BaseRenditionIsHdr="true">
            <i:HdrCapacityMax>4</i:HdrCapacityMax></x>"#;
        let m = Metadata::adobe(packet).unwrap();
        assert_eq!(m.headroom, [4., 0.]);
        assert_eq!(m.params[1][0], -2.);
        assert_eq!(m.params[2][0], 1.);
        assert_eq!(m.params[4][0], 0.25);
    }

    #[test]
    fn mpf_seeks_over_the_primary_and_reads_the_gain_only_once() {
        use std::io::{self, Cursor};
        struct Counted<'a>(Cursor<&'a [u8]>, usize);
        impl Read for Counted<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let n = self.0.read(bytes)?;
                self.1 += n;
                Ok(n)
            }
        }
        impl Seek for Counted<'_> {
            fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
                self.0.seek(pos)
            }
        }
        let packet = br#"<x xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/" g:GainMapMax="2"/>"#;
        let mut map = vec![0xff, 0xd8, 0xff, 0xe1];
        map.extend(((packet.len() + 2) as u16).to_be_bytes());
        map.extend(packet);
        map.extend([0xff, 0xda, 0, 2]);
        map.resize(1024, 1);
        map.extend([0xff, 0xd9]);
        for little in [false, true] {
            let word = if little {
                u16::to_le_bytes
            } else {
                u16::to_be_bytes
            };
            let long = if little {
                u32::to_le_bytes
            } else {
                u32::to_be_bytes
            };
            let mut bytes = b"\xff\xd8\xff\xe2\0\x4cMPF\0".to_vec();
            let tiff = bytes.len();
            bytes.extend(if little { b"II*\0" } else { b"MM\0*" });
            bytes.extend(long(8));
            bytes.extend(word(2));
            for (tag, kind, count, value) in [(0xb001, 4, 1, 2), (0xb002, 7, 32, 38)] {
                bytes.extend(word(tag));
                bytes.extend(word(kind));
                bytes.extend(long(count));
                bytes.extend(long(value));
            }
            bytes.extend(long(0));
            for v in [0, 4096, 0, 0, 0, map.len() as u32, 4096 - tiff as u32, 0] {
                bytes.extend(long(v));
            }
            assert_eq!(bytes.len(), tiff + 70);
            bytes.extend([0xff, 0xda, 0, 2]);
            bytes.resize(4094, 1);
            bytes.extend([0xff, 0xd9]);
            bytes.extend(&map);
            let mut input = BufReader::with_capacity(13, Counted(Cursor::new(&bytes), 0));
            let mut markers = Jpeg::default();
            assert_eq!(jpeg_pair(&mut input, &mut markers).unwrap().1, map);
            assert_eq!(markers.span, Some((4096, map.len() as u64)));
            assert!(input.get_ref().1 < 128 + map.len());

            // A bad length spans two complete JPEGs, ending at a valid EOI.
            // All three consumers must recover the exact first image.
            let mut oversized = bytes.clone();
            oversized.extend(&map);
            oversized[tiff + 58..tiff + 62].copy_from_slice(&long(2 * map.len() as u32));
            for keep in [Keep::Bytes, Keep::Layout, Keep::Profiles] {
                let (_, payload) =
                    locate(Cursor::new(&oversized), &mut markers, keep, None).unwrap();
                assert_eq!(markers.span, Some((4096, map.len() as u64)));
                if matches!(keep, Keep::Bytes) {
                    assert_eq!(payload, map);
                }
            }

            // A legal-looking index pointing one byte into the map must
            // fall back to scanning from the original primary SOS.
            bytes[tiff + 62..tiff + 66].copy_from_slice(&long(4097 - tiff as u32));
            for capacity in 1..=13 {
                let mut input = BufReader::with_capacity(capacity, Counted(Cursor::new(&bytes), 0));
                assert_eq!(jpeg_pair(&mut input, &mut markers).unwrap().1, map);
                assert_eq!(markers.span, Some((4096, map.len() as u64)));
                assert!(input.get_ref().1 < 64 + bytes.len());
            }
        }
    }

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
        for capacity in 1..=data.len() {
            let mut input = BufReader::with_capacity(capacity, data.as_slice());
            let mut captured = Vec::new();
            scan(&mut input, Some(&mut captured), false).unwrap();
            assert_eq!(captured, data[..14]);
            assert!(find_soi(&mut input));
        }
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
