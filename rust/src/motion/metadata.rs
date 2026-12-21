//! Read sample descriptions without loading mdat, even for a trailing moov.
use super::{Span, atom};
use std::io::{Read, Seek, SeekFrom};

#[derive(Default, Debug, Clone)]
pub struct Video {
    brand: Option<String>,
    compatible: Vec<String>,
    codec: Option<String>,
    dimensions: Option<(u16, u16)>,
    depth: Option<(u8, u8)>,
    color: Option<[u16; 3]>,
    full: Option<bool>,
}

fn word(data: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([data[offset], data[offset + 1]])
}

impl Video {
    // Windows decodes the transfer function and primaries into scRGB.
    // A 10-bit track without a container transfer tag may carry it in-band.
    pub fn prefer_float(&self) -> bool {
        match self.color.map(|c| c[1]) {
            Some(16 | 18) => true,
            None | Some(0 | 2) => self.depth.is_some_and(|(luma, _)| luma > 8),
            _ => false,
        }
    }

    pub fn has_hdr_signal(&self) -> bool {
        match self.color {
            Some([primaries, transfer, _]) => {
                matches!(transfer, 16 | 18)
                    || (primaries == 9 && self.depth.is_some_and(|(luma, _)| luma >= 10))
            }
            None => false,
        }
    }

    pub fn compatible_brands(&self) -> &[String] {
        &self.compatible
    }

    pub fn format(&self) -> String {
        let mut parts = Vec::new();
        if let Some(brand) = &self.brand {
            parts.push(brand.clone());
        }
        if let Some(c) = &self.codec {
            parts.push(c.clone());
        }
        if let Some((w, h)) = self.dimensions {
            parts.push(format!("{w} × {h}"));
        }
        parts.join(" · ")
    }
    pub fn signal(&self) -> String {
        let mut parts = Vec::new();
        if let Some((luma, chroma)) = self.depth {
            if luma == chroma {
                parts.push(format!("{luma} bit"));
            } else {
                parts.push(tr!(VideoDepth, luma, chroma));
            }
        }
        if let Some([primaries, transfer, matrix]) = self.color {
            let gamut = match primaries {
                1 => "BT.709",
                9 => "BT.2020",
                12 => "Display P3",
                _ => "",
            };
            let curve = match transfer {
                1 => "BT.709",
                13 => "sRGB",
                16 => "PQ",
                18 => "HLG",
                _ => "",
            };
            if !gamut.is_empty() {
                parts.push(gamut.into());
            }
            if !curve.is_empty() && curve != gamut {
                parts.push(curve.into());
            }
            parts.push(format!("CICP {primaries}/{transfer}/{matrix}"));
        }
        if let Some(full) = self.full {
            parts.push(
                if full {
                    tr!(FullRange)
                } else {
                    tr!(LimitedRange)
                }
                .into(),
            );
        }
        parts.join(" · ")
    }

    pub fn summary(&self) -> String {
        [self.format(), self.signal()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn bounded_prefix<'a>(
    input: &mut (impl Read + Seek),
    body: Span,
    min: usize,
    buf: &'a mut [u8],
) -> Option<&'a [u8]> {
    if body.len < min as u64 {
        return None;
    }
    let len = body.len.min(buf.len() as u64) as usize;
    input.seek(SeekFrom::Start(body.start)).ok()?;
    input.read_exact(&mut buf[..len]).ok()?;
    Some(&buf[..len])
}

fn prefix<const N: usize>(input: &mut (impl Read + Seek), body: Span) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    bounded_prefix(input, body, N, &mut bytes)?;
    Some(bytes)
}

fn read_bounded(input: &mut (impl Read + Seek), body: Span, limit: usize) -> Option<Vec<u8>> {
    let len = usize::try_from(body.len.min(limit as u64)).ok()?;
    let mut bytes = vec![0; len];
    input.seek(SeekFrom::Start(body.start)).ok()?;
    input.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn read_exact_bounded(input: &mut (impl Read + Seek), body: Span, limit: usize) -> Option<Vec<u8>> {
    let len = usize::try_from(body.len).ok()?;
    if len > limit {
        return None;
    }
    let mut bytes = vec![0; len];
    input.seek(SeekFrom::Start(body.start)).ok()?;
    input.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn brand_text(bytes: &[u8]) -> Option<String> {
    if !bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn avcc_depth(data: &[u8]) -> Option<(u8, u8)> {
    if data.len() < 7 || data[0] != 1 {
        return None;
    }
    let profile = data[1];
    let sps_count = usize::from(data[5] & 0x1f);
    let mut pos = 6usize;
    for _ in 0..sps_count {
        let end = pos.checked_add(2)?;
        let len = usize::from(word(data.get(pos..end)?, 0));
        pos = end.checked_add(len)?;
        if pos > data.len() {
            return None;
        }
    }
    let pps_count = usize::from(*data.get(pos)?);
    pos += 1;
    for _ in 0..pps_count {
        let end = pos.checked_add(2)?;
        let len = usize::from(word(data.get(pos..end)?, 0));
        pos = end.checked_add(len)?;
        if pos > data.len() {
            return None;
        }
    }
    if !matches!(profile, 66 | 77 | 88) && pos + 3 <= data.len() {
        let luma = 8 + (data[pos + 1] & 7);
        let chroma = 8 + (data[pos + 2] & 7);
        if luma <= 14 && chroma <= 14 {
            return Some((luma, chroma));
        }
    }
    match profile {
        66 | 77 | 88 | 100 => Some((8, 8)),
        110 => Some((10, 10)),
        _ => None,
    }
}

fn scan(
    input: &mut (impl Read + Seek),
    range: Span,
    level: usize,
    left: &mut usize,
    v: &mut Video,
) {
    let Some(end) = range.end() else { return };
    let mut at = range.start;
    const PATH: [&[u8; 4]; 6] = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"];
    while *left > 0 && at < end {
        *left -= 1;
        let Some((kind, body)) = atom(input, at, end, true) else {
            break;
        };
        at = body.start + body.len;
        if PATH.get(level) == Some(&&kind) {
            let skip = if &kind == b"stsd" { 8 } else { 0 };
            if body.len > skip {
                scan(
                    input,
                    Span {
                        start: body.start + skip,
                        len: body.len - skip,
                    },
                    level + 1,
                    left,
                    v,
                );
            }
            continue;
        }
        match (level, &kind) {
            (0, b"ftyp") => {
                if let Some(ftyp) = read_bounded(input, body, 4096)
                    && let Some(major) = ftyp.get(..4).and_then(brand_text)
                {
                    v.brand = Some(major);
                    v.compatible.clear();
                    if let Some(rest) = ftyp.get(8..) {
                        for chunk in rest.as_chunks::<4>().0 {
                            if let Some(brand) = brand_text(chunk)
                                && !v
                                    .compatible
                                    .iter()
                                    .any(|existing| existing.eq_ignore_ascii_case(&brand))
                            {
                                v.compatible.push(brand);
                            }
                        }
                    }
                }
            }
            (
                6,
                b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" | b"avc1" | b"avc3" | b"mp4v" | b"av01"
                | b"vp09",
            ) if v.codec.is_none() => {
                let codec = match &kind {
                    b"avc1" | b"avc3" => "H.264",
                    b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => "HEVC",
                    b"av01" => "AV1",
                    b"vp09" => "VP9",
                    _ => "MPEG-4",
                };
                v.codec = Some(format!("{codec} ({})", String::from_utf8_lossy(&kind)));
                if let Some(entry) = prefix::<78>(input, body) {
                    v.dimensions = Some((word(&entry, 24), word(&entry, 26)));
                    scan(
                        input,
                        Span {
                            start: body.start + 78,
                            len: body.len - 78,
                        },
                        7,
                        left,
                        v,
                    );
                }
            }
            (7, b"hvcC") => {
                if let Some(h) = prefix::<23>(input, body) {
                    let profile = match h[1] & 31 {
                        1 => "Main",
                        2 => "Main 10",
                        3 => "Main Still Picture",
                        4 => "Range Extensions",
                        _ => "",
                    };
                    let chroma = ["4:0:0", "4:2:0", "4:2:2", "4:4:4"][usize::from(h[16] & 3)];
                    v.depth = Some((8 + (h[17] & 7), 8 + (h[18] & 7)));
                    let name = if profile.is_empty() {
                        "HEVC".to_owned()
                    } else {
                        format!("HEVC {profile}")
                    };
                    v.codec = Some(format!(
                        "{name} · L{:.1} · {chroma}",
                        f32::from(h[12]) / 30.
                    ));
                }
            }
            (7, b"av1C") => {
                if let Some(c) = prefix::<4>(input, body)
                    && c[0] == 0x81
                {
                    let seq_profile = (c[1] >> 5) & 7;
                    let high_bitdepth = c[2] & 0x40 != 0;
                    let twelve_bit = c[2] & 0x20 != 0;
                    let depth = if high_bitdepth {
                        if seq_profile == 2 && twelve_bit {
                            12
                        } else {
                            10
                        }
                    } else {
                        8
                    };
                    v.depth = Some((depth, depth));
                }
            }
            (7, b"vpcC") => {
                if let Some(c) = bounded_prefix(input, body, 8, &mut [0; 10])
                    && c[0] <= 1
                {
                    let depth = c[6] >> 4;
                    if matches!(depth, 8 | 10 | 12) {
                        v.depth = Some((depth, depth));
                    }
                    if c[0] == 1 && v.color.is_none() && c.len() == 10 {
                        let cicp = [u16::from(c[7]), u16::from(c[8]), u16::from(c[9])];
                        if cicp.iter().any(|&code| !matches!(code, 0 | 2)) {
                            v.color = Some(cicp);
                            v.full = Some(c[6] & 1 != 0);
                        }
                    }
                }
            }
            (7, b"avcC") => {
                if let Some(data) = read_exact_bounded(input, body, 65536)
                    && let Some(depth) = avcc_depth(&data)
                {
                    v.depth = Some(depth);
                }
            }
            (7, b"colr") => {
                if let Some(c) = bounded_prefix(input, body, 10, &mut [0; 11])
                    && matches!(&c[..4], b"nclx" | b"nclc")
                {
                    v.color = Some([word(c, 4), word(c, 6), word(c, 8)]);
                    if &c[..4] == b"nclx" {
                        v.full = c.get(10).map(|flags| flags & 128 != 0);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn probe(input: &mut (impl Read + Seek), range: Span) -> Option<Video> {
    let mut v = Video::default();
    scan(input, range, 0, &mut 16384, &mut v);
    (v.brand.is_some() || v.codec.is_some()).then_some(v)
}
