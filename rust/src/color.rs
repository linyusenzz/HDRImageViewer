//! Color identifiers shared by WIC, libjxl, gain metadata and D3D11.
//! Numerical values are the SourceEncoding fields in GainMap.hlsl.
use std::io::{Read, Seek};
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Color {
    pub gamut: f32,
    pub transfer: f32,
    pub narrow: bool,
}

impl Color {
    pub fn png(tags: [u8; 4]) -> Self {
        // 1.0.50 previews non-PQ/HLG integer PNG as SDR through WIC.
        // The unmodified tags stay in Origin::Wic for floating-point export.
        let transfer = match tags[1] {
            1 | 6 | 8 | 14 | 15 => 13,
            other => other,
        };
        Self {
            narrow: tags[3] == 0,
            ..Self::cicp(tags[0], transfer)
        }
    }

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
            narrow: false,
        }
    }
}

// Only signals we understand take priority over an ICC profile or its
// colorants. In particular, DCI-P3 (11) does not have Display P3's white.
fn supported_rgb(tags: [u8; 4]) -> bool {
    matches!(
        tags,
        [1 | 9 | 12, 1 | 6 | 8 | 13 | 14 | 15 | 16 | 18, 0, 0 | 1]
    )
}

// CRC-32 covers the chunk type and payload. WIC handles the image data,
// but we consume these eight bytes independently of its metadata reader.
fn cicp_crc(tags: [u8; 4]) -> u32 {
    let mut crc = u32::MAX;
    for byte in b"cICP".iter().copied().chain(tags) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

#[cfg(test)]
pub fn png(input: impl Read + Seek) -> Option<Color> {
    png_tags(input).map(Color::png)
}

// Skip ancillary chunks without allocating their declared sizes. A single
// cICP is allowed after IHDR and before both PLTE and IDAT (PNG 3 §11.3.2.6).
pub fn png_tags(mut input: impl Read + Seek) -> Option<[u8; 4]> {
    let mut start = [0; 16];
    input.read_exact(&mut start).ok()?;
    if &start != b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR" {
        return None;
    }
    input.seek_relative(13 + 4).ok()?;
    let mut tags = None;
    let mut palette = false;
    let mut header = [0; 8];
    for _ in 0..4096 {
        input.read_exact(&mut header).ok()?;
        let len = u32::from_be_bytes(header[..4].try_into().ok()?);
        if len > i32::MAX as u32 {
            return None;
        }
        match &header[4..] {
            b"IHDR" | b"IEND" => return None,
            b"IDAT" => return tags,
            b"PLTE" => palette = true,
            b"cICP" => {
                if len != 4 || palette || tags.is_some() {
                    return None;
                }
                let mut data = [0; 4];
                let mut crc = [0; 4];
                input.read_exact(&mut data).ok()?;
                input.read_exact(&mut crc).ok()?;
                if !supported_rgb(data) || cicp_crc(data) != u32::from_be_bytes(crc) {
                    return None;
                }
                tags = Some(data);
                continue;
            }
            _ => {}
        }
        input.seek_relative(i64::from(len) + 4).ok()?;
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
        && let Some(data) = cicp.strip_prefix(b"cicp\0\0\0\0")
        && let Ok(tags) = <[u8; 4]>::try_from(data)
        && supported_rgb(tags)
        && tags[3] == 1
    {
        return Some(Color::cicp(tags[0], tags[1]));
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
    Some(Color {
        gamut,
        transfer,
        narrow: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn png_with_tags(tags: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = ::png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(::png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_chunk(::png::chunk::cICP, &tags).unwrap();
        writer.write_chunk(::png::chunk::sRGB, &[0]).unwrap();
        writer.write_image_data(&[200, 100, 50, 128]).unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn png_keeps_source_tags_and_resolves_wic_transfer_separately() {
        for (primaries, gamut) in [(1, 0.), (9, 2.), (12, 1.)] {
            for (transfer, resolved) in [
                (1, 0.),
                (6, 0.),
                (8, 0.),
                (13, 0.),
                (14, 0.),
                (15, 0.),
                (16, 3.),
                (18, 2.),
            ] {
                for range in [0, 1] {
                    let tags = [primaries, transfer, 0, range];
                    let bytes = png_with_tags(tags);
                    assert_eq!(png_tags(Cursor::new(&bytes)), Some(tags));
                    let expected = Color {
                        gamut,
                        transfer: resolved,
                        narrow: range == 0,
                    };
                    assert_eq!(png(Cursor::new(bytes)), Some(expected));
                }
            }
            for transfer in [1, 6, 14, 15] {
                assert_eq!(Color::cicp(primaries, transfer).transfer, 1.);
            }
        }
    }

    #[test]
    fn png_ignores_corrupt_duplicate_or_misplaced_cicp() {
        let mut bytes = png_with_tags([9, 16, 0, 1]);
        let (header, rest) = bytes.split_at(33); // signature + IHDR
        let (cicp, rest) = rest.split_at(16);
        let idat = bytes.windows(4).position(|v| v == b"IDAT").unwrap();
        for n in 0..idat + 4 {
            assert!(png(Cursor::new(&bytes[..n])).is_none());
        }
        let palette = b"\0\0\0\x03PLTE\0\0\0\xa7\x7a\x3d\xda";
        for invalid in [
            [header, cicp, cicp, rest].concat(),
            [header, palette, cicp, rest].concat(),
            [header, rest, cicp].concat(),
            [&header[..8], cicp, &header[8..], rest].concat(),
        ] {
            assert!(png(Cursor::new(invalid)).is_none());
        }
        bytes[45] ^= 1; // corrupt just the cICP CRC
        assert!(png(Cursor::new(bytes)).is_none());
    }

    #[test]
    fn unsupported_signals_allow_png_and_icc_fallbacks() {
        // A Display P3 colorant matrix, without any description to hint at its gamut.
        let mut profile = vec![0; 128];
        profile.extend(4u32.to_be_bytes());
        for (key, offset, size) in [
            (b"cicp", 180u32, 12u32),
            (b"rXYZ", 192, 20),
            (b"gXYZ", 212, 20),
            (b"bXYZ", 232, 20),
        ] {
            profile.extend(key);
            profile.extend(offset.to_be_bytes());
            profile.extend(size.to_be_bytes());
        }
        profile.extend(b"cicp\0\0\0\0\x09\x10\0\x01");
        for xyz in [
            [0.515102, 0.241182, -0.001049],
            [0.291965, 0.692236, 0.041882],
            [0.157153, 0.066582, 0.784378],
        ] {
            profile.extend(b"XYZ \0\0\0\0");
            for v in xyz {
                profile.extend(((v * 65536.) as i32).to_be_bytes());
            }
        }
        assert_eq!(icc(&profile), Some(Color::cicp(9, 16)));
        for tags in [
            [2, 16, 0, 1],
            [11, 13, 0, 1],
            [9, 2, 0, 1],
            [1, 1, 1, 1],
            [9, 16, 0, 2],
        ] {
            assert!(png_tags(Cursor::new(png_with_tags(tags))).is_none());
            profile[188..192].copy_from_slice(&tags);
            assert_eq!(icc(&profile), Some(Color::cicp(12, 13)));
        }
        // The ICC path has no code-range conversion. Limited range is PNG-only.
        profile[188..192].copy_from_slice(&[9, 16, 0, 0]);
        assert_eq!(icc(&profile), Some(Color::cicp(12, 13)));
    }

    #[test]
    fn icc_reads_cicp_and_rejects_bad_tag_offsets() {
        let mut data = vec![0u8; 128];
        data.extend(b"\0\0\0\x01cicp\0\0\0\x90\0\0\0\x0ccicp\0\0\0\0\x0c\x12\0\x01");
        assert_eq!(
            icc(&data),
            Some(Color {
                gamut: 1.0,
                transfer: 2.0,
                narrow: false,
            })
        );
        data[136..140].fill(255);
        assert!(icc(&data).is_none());
    }
}
