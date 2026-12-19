//! Read only IFD0 and its EXIF subdirectory. Never follow thumbnails,
//! GPS pointers or MakerNotes, or load a standalone TIFF's pixel strips.
use super::Snapshot;
use std::{
    collections::BTreeMap,
    io::{ErrorKind, Read, Seek, SeekFrom},
};

#[derive(Clone, Copy)]
struct Endian(bool);

impl Endian {
    fn short(self, data: &[u8]) -> u16 {
        let bytes = [data[0], data[1]];
        if self.0 {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        }
    }
    fn long(self, data: &[u8]) -> u32 {
        let bytes = [data[0], data[1], data[2], data[3]];
        if self.0 {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    }
}

enum Value {
    Text(String),
    Integer(u32),
    Rational(f64),
}

#[derive(Default)]
struct Directory(BTreeMap<u16, Value>);

impl Directory {
    fn text(&self, tag: u16) -> Option<&str> {
        match self.0.get(&tag)? {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    fn integer(&self, tag: u16) -> Option<u32> {
        match self.0.get(&tag)? {
            Value::Integer(n) => Some(*n),
            _ => None,
        }
    }

    fn rational(&self, tag: u16) -> Option<f64> {
        match self.0.get(&tag)? {
            Value::Rational(n) => Some(*n),
            _ => None,
        }
    }

    fn pair(&self, make: u16, model: u16) -> String {
        [self.text(make), self.text(model)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn read(input: &mut (impl Read + Seek), order: Endian, offset: u32) -> Option<Self> {
        if offset < 8 {
            return None;
        }
        input.seek(SeekFrom::Start(offset.into())).ok()?;
        let mut count = [0u8; 2];
        input.read_exact(&mut count).ok()?;
        let count = usize::from(order.short(&count));
        if count > 4096 {
            return None;
        }
        let mut entries = vec![0; count * 12];
        let mut filled = 0;
        while filled < entries.len() {
            match input.read(&mut entries[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        let mut selected = BTreeMap::new();
        for entry in entries[..filled].as_chunks::<12>().0 {
            let tag = order.short(entry);
            if !matches!(
                tag,
                0x0100
                    | 0x0101
                    | 0x010f
                    | 0x0110
                    | 0x0112
                    | 0x0132
                    | 0x8769
                    | 0x829a
                    | 0x829d
                    | 0x8827
                    | 0x9003
                    | 0x920a
                    | 0xa002
                    | 0xa003
                    | 0xa405
                    | 0xa433
                    | 0xa434
            ) {
                continue;
            }
            // A repeated tag may not amplify a malformed offset into thousands
            // of seeks. The tag set and amount read for each tag are bounded.
            selected.insert(tag, entry);
        }
        Some(Self(
            selected
                .into_iter()
                .filter_map(|(tag, entry)| value(input, order, entry).map(|v| (tag, v)))
                .collect(),
        ))
    }
}

fn value(input: &mut (impl Read + Seek), order: Endian, entry: &[u8]) -> Option<Value> {
    let kind = order.short(&entry[2..]);
    let width = match kind {
        2 => 1,
        3 => 2,
        4 | 9 => 4,
        5 | 10 => 8,
        _ => return None,
    };
    let bytes = order.long(&entry[4..]).checked_mul(width)?;
    if !(1..=65536).contains(&bytes) {
        return None;
    }
    let mut storage;
    let data = if bytes <= 4 {
        &entry[8..8 + bytes as usize]
    } else {
        input
            .seek(SeekFrom::Start(order.long(&entry[8..]).into()))
            .ok()?;
        // Only the first numeric element is used (ISO can be a vector).
        storage = vec![0; if kind == 2 { bytes } else { width } as usize];
        input.read_exact(&mut storage).ok()?;
        &storage[..]
    };
    match kind {
        2 => {
            let bytes = data.split(|b| *b == 0).next()?;
            let text: String = bytes
                .iter()
                .map(|&b| if b.is_ascii() { b as char } else { '?' })
                .collect();
            let text = text.trim();
            (!text.is_empty()).then(|| Value::Text(text.to_owned()))
        }
        3 => Some(Value::Integer(order.short(data).into())),
        4 => Some(Value::Integer(order.long(data))),
        9 => Some(Value::Integer((order.long(data) as i32).try_into().ok()?)),
        5 | 10 => {
            let number = |bytes: &[u8]| {
                let raw = order.long(bytes);
                if kind == 5 {
                    raw as f64
                } else {
                    raw as i32 as f64
                }
            };
            let value = number(data) / number(&data[4..]);
            (value.is_finite() && value > 0.).then_some(Value::Rational(value))
        }
        _ => None,
    }
}

fn date(text: &str) -> String {
    let bytes = text.as_bytes();
    if bytes.len() == 19
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 => *b == b':',
            10 => *b == b' ',
            _ => b.is_ascii_digit(),
        })
    {
        let component = |i: usize| (bytes[i] - b'0') * 10 + (bytes[i + 1] - b'0');
        let year = u16::from(component(0)) * 100 + u16::from(component(2));
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match component(5) {
            2 => 28 + u8::from(leap),
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => 0,
        };
        if year > 0
            && (1..=days).contains(&component(8))
            && component(11) < 24
            && component(14) < 60
            && component(17) < 60
        {
            return text.replacen(':', "-", 2);
        }
    }
    text.to_owned()
}

pub(super) fn read(input: &mut (impl Read + Seek)) -> Option<Snapshot> {
    input.rewind().ok()?;
    let mut header = [0u8; 8];
    input.read_exact(&mut header).ok()?;
    let order = match &header[..4] {
        b"II*\0" => Endian(true),
        b"MM\0*" => Endian(false),
        _ => return None,
    };
    let main = Directory::read(input, order, order.long(&header[4..]))?;
    let exif = main
        .integer(0x8769)
        .and_then(|offset| Directory::read(input, order, offset))
        .unwrap_or_default();
    Some(Snapshot {
        camera: main.pair(0x010f, 0x0110),
        lens: exif.pair(0xa433, 0xa434),
        taken: date(
            exif.text(0x9003)
                .or_else(|| main.text(0x0132))
                .unwrap_or_default(),
        ),
        seconds: exif.rational(0x829a),
        aperture: exif.rational(0x829d),
        iso: exif.integer(0x8827).unwrap_or_default(),
        focal: exif.rational(0x920a),
        equivalent: exif.integer(0xa405).unwrap_or_default(),
        width: exif
            .integer(0xa002)
            .or_else(|| main.integer(0x0100))
            .unwrap_or_default(),
        height: exif
            .integer(0xa003)
            .or_else(|| main.integer(0x0101))
            .unwrap_or_default(),
        orientation: main.integer(0x0112).unwrap_or_default(),
    })
}
