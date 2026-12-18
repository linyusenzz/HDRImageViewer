//! JPEG ICC APP2 sequence numbers are one-based and independent in each plane.
use crate::color::{Color, icc};

pub(super) const SIGNATURE: &[u8] = b"ICC_PROFILE\0";
pub(super) const LIMIT: usize = 16 * 1024 * 1024;
// The segment length includes its two-byte length field and the header.
const MAX_PART: usize = u16::MAX as usize - 2 - SIGNATURE.len() - 2;
const _: () = assert!(MAX_PART * u8::MAX as usize <= LIMIT);

#[derive(Default)]
pub(super) enum Profile {
    #[default]
    Empty,
    Single(Option<Color>),
    Split(Vec<Vec<u8>>),
    Invalid,
}

impl Profile {
    pub(super) fn add(&mut self, data: &[u8]) {
        let Some((&[seq, count], bytes)) = data.split_first_chunk() else {
            *self = Self::Invalid;
            return;
        };
        if seq == 0 || seq > count || bytes.is_empty() || bytes.len() > MAX_PART {
            *self = Self::Invalid;
            return;
        }
        if matches!(self, Self::Empty) {
            if count == 1 {
                // Most profiles fit in one APP2. Borrow the marker buffer.
                *self = Self::Single(icc(bytes));
                return;
            }
            *self = Self::Split(vec![Vec::new(); usize::from(count)]);
        }
        let index = usize::from(seq - 1);
        if let Self::Split(parts) = self
            && parts.len() == usize::from(count)
            && parts[index].is_empty()
        {
            parts[index] = bytes.to_vec();
        } else {
            *self = Self::Invalid;
        }
    }

    pub(super) fn color(self) -> Option<Color> {
        match self {
            Self::Single(color) => color,
            Self::Split(parts) if parts.iter().all(|p| !p.is_empty()) => icc(&parts.concat()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gain::{Jpeg, header, jpeg_pair};
    use std::io::Cursor;

    fn profile(primaries: u8, transfer: u8) -> Vec<u8> {
        let mut data = vec![0; 128];
        data.extend(b"\0\0\0\x01cicp\0\0\0\x90\0\0\0\x0ccicp\0\0\0\0");
        data.extend([primaries, transfer, 0, 1]);
        data
    }

    fn app2(bytes: &[u8]) -> Vec<u8> {
        let mut data = vec![0xff, 0xe2];
        data.extend(u16::try_from(bytes.len() + 2).unwrap().to_be_bytes());
        data.extend(bytes);
        data
    }

    fn part(seq: u8, count: u8, bytes: &[u8]) -> Vec<u8> {
        app2(&[SIGNATURE, &[seq, count], bytes].concat())
    }

    fn jpeg(markers: &[u8]) -> Vec<u8> {
        [&[0xff, 0xd8], markers, &[0xff, 0xda, 0, 2, 1, 0xff, 0xd9]].concat()
    }

    #[test]
    fn gain_planes_read_split_profiles_and_preserve_original_markers() {
        let mut iso = b"urn:iso:std:iso:ts:21496:-1\0\0\0\0\0\0".to_vec();
        for n in [0u32, 3, 0, 3, 1, 0, 0] {
            iso.extend(n.to_be_bytes());
            iso.extend(1u32.to_be_bytes());
        }
        let iso = app2(&iso);
        let base = profile(12, 1);
        let map = profile(9, 13);
        for split in [0, 1, 128, 145, 155] {
            let chunks = |bytes: &[u8]| {
                if split == 0 {
                    part(1, 1, bytes)
                } else {
                    [part(2, 2, &bytes[split..]), part(1, 2, &bytes[..split])].concat()
                }
            };
            let (a, b) = (chunks(&base), chunks(&map));
            let first = jpeg(&a);
            let second = jpeg(&[&iso[..], &b].concat());
            let mut markers = Jpeg::default();
            let (meta, bytes) =
                jpeg_pair(Cursor::new([&first[..], &second].concat()), &mut markers).unwrap();
            assert!(markers.icc && markers.iso && !meta.use_base && meta.rec709);
            assert_eq!((meta.base_gamut, meta.alternate_gamut), (1., 2.));
            assert_eq!(bytes, second);
            for (plane, original) in [(first, a), (second, b)] {
                let mut raw = Vec::new();
                header(&mut plane.as_slice(), Some(&mut raw)).unwrap();
                assert_eq!(raw, original);
            }
        }
    }

    #[test]
    fn invalid_sequences_keep_marker_evidence_without_trusting_partial_color() {
        let p = profile(12, 1);
        let first = part(1, 2, &p);
        let second = part(2, 2, &[1]);
        for fragments in [
            app2(SIGNATURE),
            part(0, 1, &p),
            part(2, 1, &p),
            first.clone(),
            [first.clone(), part(2, 2, &[])].concat(),
            [first.clone(), part(2, 3, &[1])].concat(),
            [first.clone(), first, second].concat(),
            [part(1, 1, &p), part(1, 1, &p)].concat(),
        ] {
            let plane = jpeg(&fragments);
            let result = header(&mut plane.as_slice(), None).unwrap();
            assert!(result.icc && result.gamut.is_none() && !result.rec709);
        }
    }

    #[test]
    fn largest_segment_and_last_sequence_are_bounded() {
        let mut bytes = vec![0; MAX_PART + 2];
        bytes[..2].fill(255);
        let mut profile = Profile::default();
        profile.add(&bytes);
        assert!(matches!(profile, Profile::Split(ref parts) if parts[254].len() == MAX_PART));
        bytes.push(0);
        let mut profile = Profile::default();
        profile.add(&bytes);
        assert!(matches!(profile, Profile::Invalid));
    }
}
