//! Alternate primaries belong to the derived tmap item, not to the
//! grayscale or RGB auxiliary image. libheif 1.23 does not expose this
//! item as an image handle, and its raw-property API excludes colr.
use crate::bmff::{Span, atom};
use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    path::Path,
};

pub(super) fn alternate(path: &Path, bytes: Option<&[u8]>, item: u32) -> Option<f32> {
    if let Some(bytes) = bytes {
        return alternate_bytes(bytes, item);
    }
    let file = File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    let mut input = BufReader::new(file);
    let meta = find(&mut input, 0, end, b"meta")?;
    // meta starts with a 4-byte FullBox header. Skip mdat and idat even
    // when the compressed planes are much larger than the properties.
    let props = find(&mut input, meta.start.checked_add(4)?, meta.end()?, b"iprp")?;
    if props.len > 16 * 1024 * 1024 {
        return None;
    }
    let mut data = vec![0; props.len as usize];
    input.seek(SeekFrom::Start(props.start)).ok()?;
    input.read_exact(&mut data).ok()?;
    resolve(&data, item)
}

fn alternate_bytes(bytes: &[u8], item: u32) -> Option<f32> {
    let end = bytes.len() as u64;
    let mut input = Cursor::new(bytes);
    let meta = find(&mut input, 0, end, b"meta")?;
    let props = find(&mut input, meta.start.checked_add(4)?, meta.end()?, b"iprp")?;
    if props.len > 16 * 1024 * 1024 {
        return None;
    }
    let start = usize::try_from(props.start).ok()?;
    let finish = usize::try_from(props.end()?).ok()?;
    resolve(bytes.get(start..finish)?, item)
}

fn find(input: &mut (impl Read + Seek), mut pos: u64, end: u64, tag: &[u8; 4]) -> Option<Span> {
    for _ in 0..4096 {
        let (kind, span) = atom(input, pos, end, false)?;
        if &kind == tag {
            return Some(span);
        }
        pos = span.end()?;
    }
    None
}

fn resolve(data: &[u8], item: u32) -> Option<f32> {
    let mut input = Cursor::new(data);
    let end = data.len() as u64;
    let mut pos = 0;
    let mut properties = Vec::new();
    let mut indices = Vec::new();
    for _ in 0..4096 {
        if pos == end {
            break;
        }
        let (kind, body) = atom(&mut input, pos, end, false)?;
        pos = body.end()?;
        match &kind {
            b"ipco" => {
                let mut at = body.start;
                while at < pos {
                    if properties.len() >= 32767 {
                        return None;
                    }
                    let (tag, prop) = atom(&mut input, at, pos, false)?;
                    at = prop.end()?;
                    properties.push((&tag == b"colr").then_some(prop));
                }
            }
            b"ipma" => associations(
                data.get(body.start as usize..pos as usize)?,
                item,
                &mut indices,
            )?,
            _ => {}
        }
    }
    if pos != end {
        return None;
    }
    indices.into_iter().find_map(|i| {
        let prop = (*properties.get(i)?)?;
        gamut(data.get(prop.start as usize..prop.end()? as usize)?)
    })
}

fn take<const N: usize>(input: &mut &[u8]) -> Option<[u8; N]> {
    input.split_off(..N)?.try_into().ok()
}

fn associations(mut b: &[u8], item: u32, indices: &mut Vec<usize>) -> Option<()> {
    let [version, 0, 0, flags] = take::<4>(&mut b)? else {
        return None;
    };
    if version > 1 || flags > 1 {
        return None;
    }
    let entries = u32::from_be_bytes(take(&mut b)?);
    if entries > 65536 {
        return None;
    }
    for _ in 0..entries {
        let id = if version == 0 {
            u32::from(u16::from_be_bytes(take(&mut b)?))
        } else {
            u32::from_be_bytes(take(&mut b)?)
        };
        let count = *b.split_off_first()? as usize;
        if id != item {
            b = b.get(count << flags..)?;
            continue;
        }
        // The high bit means "essential". Remaining bits are 1-based.
        if indices.len() + count > 255 {
            return None;
        }
        for _ in 0..count {
            let index = if flags == 0 {
                usize::from(*b.split_off_first()? & 0x7f)
            } else {
                usize::from(u16::from_be_bytes(take(&mut b)?) & 0x7fff)
            };
            if index > 0 {
                indices.push(index - 1)
            }
        }
    }
    Some(())
}

fn gamut(data: &[u8]) -> Option<f32> {
    match data.split_first_chunk::<4>()? {
        (b"nclx", bytes) => match u16::from_be_bytes(*bytes.first_chunk()?) {
            1 => Some(0.),
            11 | 12 => Some(1.),
            9 => Some(2.),
            _ => None,
        },
        (b"prof" | b"rICC", icc) => crate::color::icc_parts(icc).0,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prop(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [&((8 + data.len()) as u32).to_be_bytes()[..], kind, data].concat()
    }

    #[test]
    fn choose_by_item_and_property_index() {
        let colors = prop(
            b"ipco",
            &[
                prop(b"colr", b"nclx\0\x0c\0\x0d\0\x06\x80"),
                prop(b"ispe", &[0; 12]),
                prop(b"colr", b"nclx\0\x09\0\x08\0\x09\x80"),
            ]
            .concat(),
        );
        let small = prop(
            b"ipma",
            &[0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 1, 1, 0, 2, 3, 0, 2, 0x83],
        );
        let large = prop(b"ipma", &[1, 0, 0, 1, 0, 0, 0, 1, 0, 1, 0, 1, 1, 0x80, 3]);
        let data = [small, colors, large].concat();
        assert_eq!(resolve(&data, 1), Some(1.));
        assert_eq!(resolve(&data, 2), Some(2.));
        assert_eq!(resolve(&data, 65537), Some(2.));
        assert_eq!(resolve(&data, 3), None);
        for i in 0..data.len() {
            assert_eq!(resolve(&data[..i], 65537), None);
        }
        assert_eq!(gamut(b"nclx\0\x01"), Some(0.));
        assert_eq!(gamut(b"nclx\0\x02"), None);
        assert_eq!(gamut(b"prof\0"), None);
    }

    #[test]
    fn alternate_icc_uses_the_first_recognized_color_property() {
        for prefix in [b"prof", b"rICC"] {
            let mut icc = prefix.to_vec();
            icc.extend([0; 128]);
            icc.extend(b"\0\0\0\x01cicp\0\0\0\x90\0\0\0\x0ccicp\0\0\0\0\x09\x10\0\x01");
            let colors = prop(
                b"ipco",
                &[
                    prop(b"colr", b"nclx\0\x02"),
                    prop(b"colr", &icc),
                    prop(b"colr", b"nclx\0\x01"),
                ]
                .concat(),
            );
            let assoc = prop(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 2, 3, 1, 2, 3]);
            assert_eq!(resolve(&[colors, assoc].concat(), 2), Some(2.));
        }
    }

    #[test]
    fn alternate_reuses_in_memory_bytes_without_reading_disk() {
        let colors = prop(
            b"ipco",
            &[
                prop(b"colr", b"nclx\0\x0b\0\x0d\0\x06\x80"),
                prop(b"colr", b"nclx\0\x09\0\x08\0\x09\x80"),
            ]
            .concat(),
        );
        let assoc = prop(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 1, 1, 0, 2, 1, 2]);
        let iprp = prop(b"iprp", &[colors, assoc].concat());
        let meta = prop(b"meta", &[&[0u8; 4][..], &iprp].concat());
        let container = [prop(b"ftyp", b"avif\0\0\0\0avif"), meta].concat();
        let missing = Path::new("Z:/nonexistent-hdr-in-memory-only.avif");
        assert_eq!(alternate(missing, Some(&container), 1), Some(1.));
        assert_eq!(alternate(missing, Some(&container), 2), Some(2.));
        assert_eq!(alternate(missing, Some(&container), 3), None);
        assert_eq!(alternate(missing, None, 2), None);
    }

    #[test]
    #[ignore = "needs HDR_VIEWER_INTEGRATION gain-map AVIF and HEIC samples"]
    fn real_tmap_selects_alternate_primaries_only_when_requested() {
        use crate::decode::Pixels;
        use std::fs;
        let root = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap())
            .join("codecs");
        let folder = std::env::temp_dir().join(format!("hdr-tmap-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let inspect = |file: &Path| {
            let Pixels::Gain(pair) = crate::heif::decode(file).unwrap().pixels else {
                panic!("missing gain pair")
            };
            (
                pair.meta.use_base,
                pair.meta.base_gamut,
                pair.meta.alternate_gamut,
            )
        };
        for ext in ["avif", "heic"] {
            let name = format!("gainmap-Rgb.{ext}");
            let input = root.join(&name);
            let temp = folder.join(&name);
            assert_eq!(alternate(&input, None, 2), Some(2.));
            assert_eq!(inspect(&input), (true, 1., 1.));
            let mut data = fs::read(&input).unwrap();
            // Synthetic fixtures have a single channel, version zero,
            // UseBaseColorSpace and base headroom 0/1. Flip only that flag.
            let header = [0, 0, 0, 0, 0, 0x40, 0, 0, 0, 0, 0, 0, 0, 1];
            let pos = data
                .windows(header.len())
                .position(|w| w == header)
                .unwrap();
            data[pos + 5] = 0;
            fs::write(&temp, &data).unwrap();
            assert_eq!(inspect(&temp), (false, 1., 2.));
            let target = b"colrnclx\0\x09\0\x08";
            let pos = data
                .windows(target.len())
                .position(|w| w == target)
                .unwrap();
            data[pos + 9] = 1;
            fs::write(&temp, &data).unwrap();
            assert_eq!(inspect(&temp), (false, 1., 0.));
            data[pos + 9] = 2;
            fs::write(&temp, &data).unwrap();
            assert_eq!(inspect(&temp), (false, 1., 1.));
            fs::remove_file(&temp).unwrap();
        }
        fs::remove_dir(folder).unwrap();
    }
}
