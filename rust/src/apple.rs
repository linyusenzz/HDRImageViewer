//! Apple HDRGainMap stores a linear boost ratio, unlike ISO's log2 curve.
//! Keep MakerNote offsets relative to the Apple iOS signature.
use crate::gain::Metadata;

pub const AUX: &[u8] = b"urn:com:apple:photo:2020:aux:hdrgainmap";

pub fn metadata(ratio: f32) -> Metadata {
    let ratio = ratio.clamp(1.0, 64.0);
    Metadata {
        params: [
            [0.0; 4],
            [ratio, ratio, ratio, 0.0],
            [1.0; 4],
            [0.0; 4],
            [0.0; 4],
        ],
        headroom: [0.0, ratio.log2()],
        apple: true,
        use_base: true,
        base_gamut: 0.0,
        alternate_gamut: 1.0,
        rec709: false,
        base_managed: false,
    }
}

pub(crate) fn xmp_slice(data: &[u8]) -> Option<&[u8]> {
    for (open, close) in [
        (&b"<x:xmpmeta"[..], &b"</x:xmpmeta>"[..]),
        (&b"<rdf:RDF"[..], &b"</rdf:RDF>"[..]),
    ] {
        if let Some(start) = data.windows(open.len()).position(|w| w == open) {
            let rest = &data[start..];
            return Some(match rest.windows(close.len()).position(|w| w == close) {
                Some(end) => &rest[..end + close.len()],
                None => rest,
            });
        }
    }
    let start = data.iter().position(|&b| b == b'<')?;
    Some(&data[start..])
}

pub fn xmp(data: &[u8]) -> Option<f32> {
    let slice = xmp_slice(data)?;
    let text = String::from_utf8_lossy(slice);
    let doc = roxmltree::Document::parse(text.trim_end_matches('\0')).ok()?;
    const KEY: &str = "HDRGainMapHeadroom";
    doc.descendants().find_map(|node| {
        let raw = if node.is_element() && node.tag_name().name() == KEY {
            node.text()
        } else {
            node.attributes()
                .find(|a| a.name() == KEY)
                .map(|a| a.value())
        }?;
        raw.trim()
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite() && *n > 1.0)
    })
}

pub fn maker(data: &[u8]) -> Option<f32> {
    const PREFIX: &[u8] = b"Apple iOS\0\0\x01";
    let mut offset = 0;
    while let Some(found) = data
        .get(offset..)?
        .windows(PREFIX.len())
        .position(|s| s == PREFIX)
    {
        let start = offset + found;
        if let Some(ratio) = parse_maker(&data[start..]) {
            return Some(ratio);
        }
        offset = start + PREFIX.len();
    }
    None
}

fn parse_maker(note: &[u8]) -> Option<f32> {
    let little = match note.get(12..14)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let word = |i: usize| -> Option<u16> {
        let bytes = note.get(i..i + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let long = |i: usize| -> Option<u32> {
        let bytes = note.get(i..i + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    let number = |i: usize| -> Option<f32> {
        if long(i + 4)? == 0 {
            return None;
        }
        let raw = long(i + 8)?;
        let offset = raw as usize;
        let value = match word(i + 2)? {
            3 => word(i + 8)? as f32,
            4 => raw as f32,
            kind @ (5 | 10) => {
                let cast = |v: u32| {
                    if kind == 10 {
                        v as i32 as f32
                    } else {
                        v as f32
                    }
                };
                let denominator = cast(long(offset + 4)?);
                if denominator == 0.0 {
                    return None;
                }
                cast(long(offset)?) / denominator
            }
            11 => f32::from_bits(raw),
            12 => {
                let b = note.get(offset..offset + 8)?.try_into().ok()?;
                (if little {
                    f64::from_le_bytes(b)
                } else {
                    f64::from_be_bytes(b)
                }) as f32
            }
            _ => return None,
        };
        value.is_finite().then_some(value)
    };
    let (mut a, mut b) = (None, None);
    let end = 16 + usize::from(word(14)?) * 12;
    note.get(..end)?;
    for i in (16..end).step_by(12) {
        match word(i)? {
            33 => a = number(i),
            48 => b = number(i),
            _ => {}
        }
    }
    let a = a?;
    let stops = match b {
        Some(b) if a >= 1.0 && b <= 0.01 => 3.0 - 70.0 * b,
        Some(_) => 0.8 * a + 1.0,
        None => a,
    };
    (stops > 0.0 && stops.is_finite())
        .then(|| stops.min(6.0).exp2())
        .filter(|&ratio| ratio > 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_maker_note_reads_signed_rationals_beyond_the_entry_table() {
        // Recreate just the two fields from the iPhone 13 Pro fixture.
        let mut note = b"Apple iOS\0\0\x01MM\0\x38".to_vec();
        note.resize(1478, 0);
        for (entry, tag, offset, n, d) in [
            (28, 33, 1400u32, 117926i32, 114993i32),
            (41, 48, 1470, 769, 456192),
        ] {
            let i = 16 + entry * 12;
            note[i..i + 8].copy_from_slice(&[0, tag, 0, 10, 0, 0, 0, 1]);
            note[i + 8..i + 12].copy_from_slice(&offset.to_be_bytes());
            let j = offset as usize;
            note[j..j + 4].copy_from_slice(&n.to_be_bytes());
            note[j + 4..j + 8].copy_from_slice(&d.to_be_bytes());
        }
        assert_eq!(maker(&note[..256]), None);
        let ratio = maker(&note).unwrap();
        assert!((ratio - 7.3717).abs() < 0.0002);
    }

    #[test]
    fn maker_note_ratios_and_bad_offsets() {
        let mut note = b"Apple iOS\0\0\x01MM\0\x02".to_vec();
        note.extend([0, 33, 0, 5, 0, 0, 0, 1, 0, 0, 0, 40]);
        note.extend([0, 48, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0]);
        note.extend([0, 0, 0, 5, 0, 0, 0, 4]);
        assert_eq!(maker(&note), Some(8.0));
        note[37] = 1;
        assert_eq!(maker(&note), Some(4.0));
        note[24..28].fill(255);
        assert_eq!(maker(&note), None);
    }

    #[test]
    fn maker_scans_all_occurrences_after_invalid_or_tagless_prefix() {
        // First occurrence has invalid endianness; second has valid IFD without tag 33;
        // third carries the real Apple headroom tags.
        let mut payload = b"prefixApple iOS\0\0\x01XX\0\0".to_vec();
        payload.extend(b"Apple iOS\0\0\x01MM\0\x01");
        payload.extend([0, 1, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0]);
        let mut valid = b"Apple iOS\0\0\x01MM\0\x02".to_vec();
        valid.extend([0, 33, 0, 5, 0, 0, 0, 1, 0, 0, 0, 40]);
        valid.extend([0, 48, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0]);
        valid.extend([0, 0, 0, 5, 0, 0, 0, 4]);
        payload.extend(&valid);
        assert_eq!(maker(&payload), Some(8.0));
    }

    #[test]
    fn xmp_extracts_packet_with_wrapper_and_trailing_bytes() {
        let packet = b"<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
            <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\
            <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
            <rdf:Description xmlns:apdi=\"http://ns.apple.com/HDRGainMap/1.0/\" apdi:HDRGainMapHeadroom=\"3.5\"/>\
            </rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>\xff\x00trailing";
        assert_eq!(xmp(packet), Some(3.5));
    }
}
