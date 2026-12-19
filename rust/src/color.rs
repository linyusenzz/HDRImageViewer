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
    if count == 0 || count > 4096 {
        return None;
    }
    let entries = profile.get(132..132 + count * 12)?;
    entries.as_chunks::<12>().0.iter().find_map(|entry| {
        if &entry[..4] != key {
            return None;
        }
        let start = be32(&entry[4..])?;
        let length = be32(&entry[8..])?;
        if length == 0 {
            return None;
        }
        profile.get(start..start.checked_add(length)?)
    })
}

fn cicp_tag(profile: &[u8]) -> Option<[u8; 4]> {
    let data = tag(profile, b"cicp")?.strip_prefix(b"cicp\0\0\0\0")?;
    let tags = *data.first_chunk::<4>()?;
    (tags[2] == 0 && tags[3] <= 1).then_some(tags)
}

fn clean_tag_string(raw: &str) -> Option<String> {
    let slice = raw.split('\0').next().unwrap_or(raw).trim();
    (!slice.is_empty()).then(|| slice.to_owned())
}

fn read_text_tag(data: &[u8]) -> Option<String> {
    match data.get(..4)? {
        b"desc" => {
            let len = be32(data.get(8..12)?)?;
            if len == 0 {
                return None;
            }
            let raw = data.get(12..)?;
            let slice = &raw[..len.min(raw.len())];
            let slice = slice.split(|&b| b == 0).next().unwrap_or(slice);
            clean_tag_string(&String::from_utf8_lossy(slice))
        }
        b"mluc" => {
            let count = be32(data.get(8..12)?)?;
            let record_size = be32(data.get(12..16)?)?;
            if count == 0 || count > 64 || record_size < 12 {
                return None;
            }
            let mut combined = String::new();
            for i in 0..count {
                let Some(offset) = i
                    .checked_mul(record_size)
                    .and_then(|n| 16usize.checked_add(n))
                else {
                    break;
                };
                let Some(record) = offset.checked_add(12).and_then(|end| data.get(offset..end))
                else {
                    break;
                };
                let (Some(str_len), Some(str_off)) = (be32(&record[4..8]), be32(&record[8..12]))
                else {
                    continue;
                };
                if str_len == 0 || str_len % 2 != 0 {
                    continue;
                }
                let Some(bytes) = str_off
                    .checked_add(str_len)
                    .and_then(|end| data.get(str_off..end))
                else {
                    continue;
                };
                let decoded: String = char::decode_utf16(
                    bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| u16::from_be_bytes(*pair))
                        .take(4096),
                )
                .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                .take_while(|&c| c != '\0')
                .collect();
                if let Some(clean) = clean_tag_string(&decoded) {
                    if !combined.is_empty() {
                        combined.push(' ');
                    }
                    combined.push_str(&clean);
                }
            }
            (!combined.is_empty()).then_some(combined)
        }
        b"text" => {
            let raw = data.get(8..)?;
            let slice = raw.split(|&b| b == 0).next().unwrap_or(raw);
            clean_tag_string(&String::from_utf8_lossy(slice))
        }
        _ => None,
    }
}

fn metadata_text(profile: &[u8]) -> Option<String> {
    let mut out = String::new();
    for key in [b"desc", b"dmdd", b"cprt"] {
        if let Some(value) = tag(profile, key).and_then(read_text_tag) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&value);
        }
    }
    (!out.is_empty()).then(|| out.to_ascii_lowercase())
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(abs, _)| {
        let before = haystack[..abs].chars().next_back();
        let after = haystack[abs + needle.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
    })
}

fn text_gamut(text: &str) -> Option<f32> {
    if contains_any(
        text,
        &[
            "display p3",
            "display-p3",
            "displayp3",
            "dci-p3",
            "dci p3",
            "dcip3",
            "p3 d65",
            "p3-d65",
            "apple wide color",
        ],
    ) {
        Some(1.0)
    } else if contains_any(text, &["adobe rgb", "adobe-rgb", "adobergb", "clayrgb"]) {
        Some(4.0)
    } else if contains_any(
        text,
        &[
            "prophoto", "romm rgb", "romm-rgb", "rommrgb", "rimm rgb", "rimm-rgb",
        ],
    ) {
        Some(3.0)
    } else if contains_any(
        text,
        &[
            "bt.2020",
            "bt2020",
            "bt 2020",
            "bt-2020",
            "rec.2020",
            "rec. 2020",
            "rec2020",
            "rec 2020",
            "rec-2020",
            "bt.2100",
            "bt2100",
            "bt 2100",
            "bt-2100",
            "rec.2100",
            "rec. 2100",
            "rec2100",
            "rec 2100",
            "rec-2100",
        ],
    ) {
        Some(2.0)
    } else if contains_any(
        text,
        &[
            "srgb",
            "iec 61966-2-1",
            "iec61966-2-1",
            "iec61966-2.1",
            "bt.709",
            "bt709",
            "bt 709",
            "bt-709",
            "rec.709",
            "rec. 709",
            "rec709",
            "rec 709",
            "rec-709",
        ],
    ) {
        Some(0.0)
    } else {
        None
    }
}

fn text_transfer(text: &str) -> Option<f32> {
    if contains_any(
        text,
        &[
            "hlg",
            "arib std-b67",
            "arib-std-b67",
            "aribstdb67",
            "std-b67",
            "stdb67",
            "hybrid log-gamma",
        ],
    ) {
        Some(2.0)
    } else if contains_any(
        text,
        &[
            "smpte st 2084",
            "smpte-st-2084",
            "st 2084",
            "st-2084",
            "st2084",
            "smptest2084",
            "perceptual quantizer",
        ],
    ) || contains_word(text, "pq")
    {
        Some(3.0)
    } else if contains_any(
        text,
        &[
            "bt.709", "bt709", "bt 709", "bt-709", "rec.709", "rec. 709", "rec709", "rec 709",
            "rec-709",
        ],
    ) {
        Some(1.0)
    } else {
        None
    }
}

fn matrix_gamut(profile: &[u8]) -> Option<f32> {
    let mut matrix = [0f64; 9];
    for (c, key) in [b"rXYZ", b"gXYZ", b"bXYZ"].iter().enumerate() {
        let xyz = tag(profile, key)?;
        if !xyz.starts_with(b"XYZ ") {
            return None;
        }
        for (i, bytes) in xyz.get(8..20)?.as_chunks::<4>().0.iter().enumerate() {
            matrix[3 * c + i] = f64::from(i32::from_be_bytes(*bytes)) / 65536.0;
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
                .all(|(a, b)| (a - b).abs() <= 0.003)
        })
        .map(|i| i as f32)
}

pub(crate) fn icc_parts(profile: &[u8]) -> (Option<f32>, Option<f32>) {
    let cicp = cicp_tag(profile);
    let cicp_gamut = cicp.and_then(|tags| match tags[0] {
        1 => Some(0.0),
        11 | 12 => Some(1.0),
        9 => Some(2.0),
        _ => None,
    });
    let cicp_transfer = cicp.and_then(|tags| match tags[1] {
        13 => Some(0.0),
        1 | 6 | 14 | 15 => Some(1.0),
        18 => Some(2.0),
        16 => Some(3.0),
        8 => Some(4.0),
        _ => None,
    });
    let text = (cicp_gamut.is_none() || cicp_transfer.is_none())
        .then(|| metadata_text(profile))
        .flatten();
    let gamut = cicp_gamut
        .or_else(|| matrix_gamut(profile))
        .or_else(|| text.as_deref().and_then(text_gamut));
    let transfer = cicp_transfer.or_else(|| text.as_deref().and_then(text_transfer));
    (gamut, transfer)
}

pub fn icc(profile: &[u8]) -> Option<Color> {
    let (gamut, transfer) = icc_parts(profile);
    if gamut.is_none() && !transfer.is_some_and(|t| t != 0.0) {
        return None;
    }
    Some(Color {
        gamut: gamut.unwrap_or(0.0),
        transfer: transfer.unwrap_or(0.0),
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
        }
        // Invalid ICC cicp matrix/range falls back to the Display P3 colorants.
        for tags in [[1, 1, 1, 1], [9, 16, 0, 2]] {
            profile[188..192].copy_from_slice(&tags);
            assert_eq!(icc(&profile), Some(Color::cicp(12, 13)));
        }
        // Partial and narrow-range ICC cicp tags combine independently with colorants.
        profile[188..192].copy_from_slice(&[2, 16, 0, 1]);
        assert_eq!(icc(&profile), Some(Color::cicp(12, 16)));
        profile[188..192].copy_from_slice(&[9, 2, 0, 1]);
        assert_eq!(icc(&profile), Some(Color::cicp(9, 13)));
        profile[188..192].copy_from_slice(&[9, 16, 0, 0]);
        assert_eq!(icc(&profile), Some(Color::cicp(9, 16)));
    }

    fn icc_profile(tags: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut data = vec![0u8; 128];
        data.extend((tags.len() as u32).to_be_bytes());
        let mut offset = 132 + tags.len() * 12;
        for (key, payload) in tags {
            data.extend(*key);
            data.extend((offset as u32).to_be_bytes());
            data.extend((payload.len() as u32).to_be_bytes());
            offset += payload.len();
        }
        for (_, payload) in tags {
            data.extend(*payload);
        }
        data
    }

    fn desc_tag(text: &str) -> Vec<u8> {
        let mut out = b"desc\0\0\0\0".to_vec();
        out.extend(((text.len() + 1) as u32).to_be_bytes());
        out.extend(text.as_bytes());
        out.push(0);
        out
    }

    fn text_tag(text: &str) -> Vec<u8> {
        let mut out = b"text\0\0\0\0".to_vec();
        out.extend(text.as_bytes());
        out.push(0);
        out
    }

    fn mluc_tag(records: &[([u8; 4], &str)]) -> Vec<u8> {
        let mut out = b"mluc\0\0\0\0".to_vec();
        out.extend((records.len() as u32).to_be_bytes());
        out.extend(12u32.to_be_bytes());
        let encoded: Vec<Vec<u8>> = records
            .iter()
            .map(|(_, text)| {
                text.encode_utf16()
                    .flat_map(u16::to_be_bytes)
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut offset = 16 + records.len() * 12;
        for ((lang, _), bytes) in records.iter().zip(&encoded) {
            out.extend(lang);
            out.extend((bytes.len() as u32).to_be_bytes());
            out.extend((offset as u32).to_be_bytes());
            offset += bytes.len();
        }
        for bytes in encoded {
            out.extend(bytes);
        }
        out
    }

    fn xyz_tag(xyz: [f64; 3]) -> Vec<u8> {
        let mut out = b"XYZ \0\0\0\0".to_vec();
        for v in xyz {
            out.extend(((v * 65536.0).round() as i32).to_be_bytes());
        }
        out
    }

    #[test]
    fn icc_text_tags_prevent_pq_false_positives_and_ignore_binary_headers() {
        for (name, expected_gamut) in [
            ("HP Quick sRGB", 0.0),
            ("Display P3 (Sharp Q)", 1.0),
            ("Desktop Quick sRGB", 0.0),
            ("sRGB PQTest", 0.0),
        ] {
            let desc_prof = icc_profile(&[(b"desc", &desc_tag(name))]);
            assert_eq!(
                icc(&desc_prof),
                Some(Color {
                    gamut: expected_gamut,
                    transfer: 0.0,
                    narrow: false,
                }),
                "desc {name}"
            );
            // Put literal "PQ" bytes into the mluc record header (language/country)
            // so a raw-slice scanner would falsely flag PQ.
            let mluc_prof = icc_profile(&[(b"desc", &mluc_tag(&[(*b"PQUS", name)]))]);
            assert_eq!(
                icc(&mluc_prof),
                Some(Color {
                    gamut: expected_gamut,
                    transfer: 0.0,
                    narrow: false,
                }),
                "mluc {name}"
            );
        }
        // Copyright year 2020 must not be mistaken for BT.2020.
        let cprt_2020 = icc_profile(&[
            (b"desc", &desc_tag("Custom Studio Monitor")),
            (b"cprt", &text_tag("Copyright 2020 Example Corp")),
        ]);
        assert_eq!(icc(&cprt_2020), None);
    }

    #[test]
    fn icc_parses_desc_dmdd_cprt_aliases_and_preserves_transfer_without_gamut() {
        let pq_desc = icc_profile(&[(b"desc", &desc_tag("Display P3 PQ"))]);
        assert_eq!(icc(&pq_desc), Some(Color::cicp(12, 16)));

        let pq_dash = icc_profile(&[(b"desc", &desc_tag("Rec.2020-PQ"))]);
        assert_eq!(icc(&pq_dash), Some(Color::cicp(9, 16)));

        let pq_cprt = icc_profile(&[
            (b"dmdd", &mluc_tag(&[(*b"enUS", "Apple Wide Color")])),
            (b"cprt", &text_tag("SMPTE ST 2084 transfer")),
        ]);
        assert_eq!(icc(&pq_cprt), Some(Color::cicp(12, 16)));

        let hlg_mluc = icc_profile(&[(
            b"desc",
            &mluc_tag(&[(*b"jaJP", "Rec.2020"), (*b"enUS", "Hybrid Log-Gamma")]),
        )]);
        assert_eq!(icc(&hlg_mluc), Some(Color::cicp(9, 18)));

        for (label, expected) in [
            ("P3 D65", 1.0),
            ("Apple Wide Color", 1.0),
            ("ClayRGB", 4.0),
            ("RIMM RGB", 3.0),
            ("IEC 61966-2-1", 0.0),
        ] {
            let prof = icc_profile(&[(b"desc", &desc_tag(label))]);
            assert_eq!(
                icc(&prof),
                Some(Color {
                    gamut: expected,
                    transfer: 0.0,
                    narrow: false,
                }),
                "{label}"
            );
        }

        // Preserve detected PQ/HLG transfer even when gamut is unknown.
        let pq_only = icc_profile(&[(b"cprt", &text_tag("Perceptual Quantizer"))]);
        assert_eq!(icc_parts(&pq_only), (None, Some(3.0)));
        assert_eq!(
            icc(&pq_only),
            Some(Color {
                gamut: 0.0,
                transfer: 3.0,
                narrow: false,
            })
        );
        let hlg_only = icc_profile(&[(b"desc", &desc_tag("Custom ARIB STD-B67"))]);
        assert_eq!(icc_parts(&hlg_only), (None, Some(2.0)));
        assert_eq!(
            icc(&hlg_only),
            Some(Color {
                gamut: 0.0,
                transfer: 2.0,
                narrow: false,
            })
        );
    }

    #[test]
    fn icc_supports_dci_p3_padded_and_partial_cicp_and_tight_matrix_tolerance() {
        // DCI-P3 (11) without any matrix or description.
        let dci_p3 = icc_profile(&[(b"cicp", b"cicp\0\0\0\0\x0b\x0d\0\x01")]);
        assert_eq!(icc(&dci_p3), Some(Color::cicp(12, 13)));

        // Padded 16-byte cicp tag.
        let padded = icc_profile(&[(b"cicp", b"cicp\0\0\0\0\x09\x12\0\x01\0\0\0\0")]);
        assert_eq!(icc(&padded), Some(Color::cicp(9, 18)));

        // Partial cicp: unspecified transfer falls back to text tag; unspecified
        // primaries with PQ preserves transfer without fabricating a gamut in icc_parts.
        let partial_t = icc_profile(&[
            (b"cicp", b"cicp\0\0\0\0\x09\x02\0\x01"),
            (b"desc", &desc_tag("Hybrid Log-Gamma")),
        ]);
        assert_eq!(icc(&partial_t), Some(Color::cicp(9, 18)));

        let partial_p_pq = icc_profile(&[(b"cicp", b"cicp\0\0\0\0\x02\x10\0\x01")]);
        assert_eq!(icc_parts(&partial_p_pq), (None, Some(3.0)));
        assert_eq!(icc(&partial_p_pq), Some(Color::cicp(1, 16)));

        // Unspecified primaries with sRGB transfer still returns None so unknown gamuts
        // are not mislabelled as BT.709.
        let partial_p_srgb = icc_profile(&[(b"cicp", b"cicp\0\0\0\0\x02\x0d\0\x01")]);
        assert_eq!(icc_parts(&partial_p_srgb), (None, Some(0.0)));
        assert_eq!(icc(&partial_p_srgb), None);

        // 0.003 matrix tolerance: 0.002 matches sRGB, 0.005 does not snap to sRGB.
        let near_srgb = icc_profile(&[
            (b"rXYZ", &xyz_tag([0.436066 + 0.002, 0.222488, 0.013916])),
            (b"gXYZ", &xyz_tag([0.385147, 0.716873, 0.097076])),
            (b"bXYZ", &xyz_tag([0.143066, 0.060608, 0.714096])),
        ]);
        assert_eq!(icc(&near_srgb), Some(Color::default()));

        let custom_matrix = icc_profile(&[
            (b"rXYZ", &xyz_tag([0.436066 + 0.005, 0.222488, 0.013916])),
            (b"gXYZ", &xyz_tag([0.385147, 0.716873, 0.097076])),
            (b"bXYZ", &xyz_tag([0.143066, 0.060608, 0.714096])),
        ]);
        assert_eq!(icc(&custom_matrix), None);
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
