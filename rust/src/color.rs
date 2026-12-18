//! Color identifiers shared by WIC, libjxl, gain metadata and D3D11.
//! Numerical values are the SourceEncoding fields in GainMap.hlsl.
use std::io::{Read, Seek};
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Color {
    pub gamut: f32,
    pub transfer: f32,
}

impl Color {
    pub fn cicp(primaries: u8, transfer: u8) -> Self {
        Self {
            gamut: match primaries {
                11 | 12 => 1.0,
                9 => 2.0,
                _ => 0.0,
            },
            transfer: match transfer {
                1 | 6 | 14 | 15 => 1.0,
                18 => 2.0,
                16 => 3.0,
                8 => 4.0,
                _ => 0.0,
            },
        }
    }
}

// Skip ancillary chunks without allocating their declared sizes. The WIC
// decoder independently validates the pixel stream.
#[cfg(test)]
pub fn png(input: impl Read + Seek) -> Option<Color> {
    png_tags(input).map(|v| Color::cicp(v[0], v[1]))
}

pub fn png_tags(mut input: impl Read + Seek) -> Option<[u8; 4]> {
    let mut header = [0; 8];
    input.read_exact(&mut header).ok()?;
    if &header != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    for _ in 0..4096 {
        input.read_exact(&mut header).ok()?;
        let len = u32::from_be_bytes(header[..4].try_into().ok()?);
        match &header[4..] {
            b"IDAT" | b"IEND" => return None,
            b"cICP" if len == 4 => {
                let mut data = [0; 4];
                input.read_exact(&mut data).ok()?;
                if data[2] != 0 || data[3] != 1 {
                    return None;
                }
                return Some(data);
            }
            _ => input.seek_relative(i64::from(len) + 4).ok()?,
        }
    }
    None
}

fn be32(bytes: &[u8]) -> Option<usize> {
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize)
}

fn tag<'a>(profile: &'a [u8], key: &[u8; 4]) -> Option<&'a [u8]> {
    let count = be32(profile.get(128..)?)?;
    if count > 4096 {
        return None;
    }
    let entries = profile.get(132..132 + count * 12)?;
    let entry = entries
        .as_chunks::<12>()
        .0
        .iter()
        .find(|e| &e[..4] == key)?;
    let start = be32(&entry[4..])?;
    let length = be32(&entry[8..])?;
    profile.get(start..start.checked_add(length)?)
}

fn matrix_gamut(profile: &[u8]) -> Option<f32> {
    let mut matrix = [0f32; 9];
    for (c, key) in [b"rXYZ", b"gXYZ", b"bXYZ"].iter().enumerate() {
        let xyz = tag(profile, key)?;
        if !xyz.starts_with(b"XYZ ") {
            return None;
        }
        for (i, bytes) in xyz.get(8..20)?.as_chunks::<4>().0.iter().enumerate() {
            matrix[3 * c + i] = i32::from_be_bytes(*bytes) as f32 / 65536.0;
        }
    }
    // D50-adapted XYZ colorants, matching IccColorProfileDetector.cs.
    let references = [
        [
            0.436066, 0.222488, 0.013916, 0.385147, 0.716873, 0.097076, 0.143066, 0.060608,
            0.714096,
        ],
        [
            0.515102, 0.241182, -0.001049, 0.291965, 0.692236, 0.041882, 0.157153, 0.066582,
            0.784378,
        ],
        [
            0.673459, 0.279033, -0.001931, 0.165661, 0.675338, 0.029979, 0.125100, 0.045629,
            0.797162,
        ],
        [
            0.797675, 0.288040, 0.0, 0.135192, 0.711874, 0.0, 0.031353, 0.000086, 0.824905,
        ],
        [
            0.609741, 0.311111, 0.019470, 0.205276, 0.625671, 0.060867, 0.149185, 0.063217,
            0.744568,
        ],
    ];
    references
        .iter()
        .position(|reference| {
            matrix
                .iter()
                .zip(reference)
                .all(|(a, b)| (a - b).abs() < 0.015)
        })
        .map(|i| i as f32)
}

pub fn icc(profile: &[u8]) -> Option<Color> {
    if let Some(cicp) = tag(profile, b"cicp")
        && cicp.starts_with(b"cicp")
        && cicp.len() >= 12
    {
        return Some(Color::cicp(cicp[8], cicp[9]));
    }
    let desc = tag(profile, b"desc")
        .or_else(|| tag(profile, b"dmdd"))
        .unwrap_or_default();
    let text = String::from_utf8_lossy(desc)
        .to_ascii_lowercase()
        .replace(['\0', ' ', '.', '-'], "");
    let gamut = matrix_gamut(profile).or_else(|| {
        if text.contains("displayp3") || text.contains("dcip3") {
            Some(1.0)
        } else if text.contains("2020") || text.contains("2100") {
            Some(2.0)
        } else if text.contains("prophoto") || text.contains("romm") {
            Some(3.0)
        } else if text.contains("adobergb") {
            Some(4.0)
        } else if text.contains("srgb") || text.contains("709") {
            Some(0.0)
        } else {
            None
        }
    })?;
    let transfer = if text.contains("hlg") || text.contains("stdb67") {
        2.0
    } else if text.contains("pq") || text.contains("2084") {
        3.0
    } else if text.contains("bt709") || text.contains("rec709") {
        1.0
    } else {
        0.0
    };
    Some(Color { gamut, transfer })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn png_hdr_is_read_before_idat_and_truncated_metadata_is_safe() {
        let bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x01tEXta\0\0\0\0\0\0\0\x04cICP\x09\x10\0\x01";
        assert_eq!(
            png(Cursor::new(bytes)),
            Some(Color {
                gamut: 2.0,
                transfer: 3.0
            })
        );
        for n in 0..bytes.len() {
            assert!(png(Cursor::new(&bytes[..n])).is_none());
        }
        assert!(
            png(Cursor::new(
                b"\x89PNG\r\n\x1a\n\0\0\0\0IDAT\0\0\0\0\0\0\0\x04cICP\x09\x10\0\x01"
            ))
            .is_none()
        );
    }

    #[test]
    fn icc_reads_cicp_and_rejects_bad_tag_offsets() {
        let mut data = vec![0u8; 128];
        data.extend(b"\0\0\0\x01cicp\0\0\0\x90\0\0\0\x0ccicp\0\0\0\0\x0c\x12\0\x01");
        assert_eq!(
            icc(&data),
            Some(Color {
                gamut: 1.0,
                transfer: 2.0
            })
        );
        data[136..140].fill(255);
        assert!(icc(&data).is_none());
    }
}
