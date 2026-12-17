//! Read sample descriptions without loading mdat, even for a trailing moov.
use super::{Span, atom};
use std::io::{Read, Seek, SeekFrom};

#[derive(Default, Debug, Clone)]
pub struct Video {
    brand: Option<String>,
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

fn prefix<const N: usize>(input: &mut (impl Read + Seek), body: Span) -> Option<[u8; N]> {
    if body.len < N as u64 {
        return None;
    }
    let mut bytes = [0; N];
    input.seek(SeekFrom::Start(body.start)).ok()?;
    input.read_exact(&mut bytes).ok()?;
    Some(bytes)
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
                if let Some(brand) = prefix::<4>(input, body)
                    && brand.iter().all(|b| b.is_ascii_graphic() || *b == b' ')
                {
                    v.brand = Some(String::from_utf8_lossy(&brand).trim().to_owned());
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
                    v.codec = Some(format!(
                        "HEVC {profile} · L{:.1} · {chroma}",
                        f32::from(h[12]) / 30.
                    ));
                }
            }
            (7, b"colr") => {
                if let Some(c) = prefix::<10>(input, body)
                    && matches!(&c[..4], b"nclx" | b"nclc")
                {
                    v.color = Some([word(&c, 4), word(&c, 6), word(&c, 8)]);
                    if &c[..4] == b"nclx" {
                        v.full = prefix::<11>(input, body).map(|c| c[10] & 128 != 0);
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
