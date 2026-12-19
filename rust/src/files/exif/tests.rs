use super::*;
use std::io::Cursor;

fn inspect(data: &[u8]) -> Option<Snapshot> {
    containers::read(&mut Cursor::new(data), data.len() as u64)
}

fn directory(out: &mut Vec<u8>, at: usize, entries: &[(u16, u16, &[u8])]) {
    out[at..at + 2].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    for (n, &(tag, kind, payload)) in entries.iter().enumerate() {
        let start = at + 2 + n * 12;
        let width = match kind {
            2 => 1,
            3 => 2,
            4 => 4,
            5 => 8,
            _ => unreachable!(),
        };
        let count = (payload.len() / width) as u32;
        out[start..start + 2].copy_from_slice(&tag.to_le_bytes());
        out[start + 2..start + 4].copy_from_slice(&kind.to_le_bytes());
        out[start + 4..start + 8].copy_from_slice(&count.to_le_bytes());
        if payload.len() <= 4 {
            out[start + 8..start + 8 + payload.len()].copy_from_slice(payload);
        } else {
            let offset = out.len() as u32;
            out[start + 8..start + 12].copy_from_slice(&offset.to_le_bytes());
            out.extend(payload);
        }
    }
}

fn photo() -> Vec<u8> {
    let mut data = vec![0; 264];
    data[..8].copy_from_slice(b"II*\0\x08\0\0\0");
    directory(
        &mut data,
        8,
        &[
            (0x010f, 2, b"ABC\0"),
            (0x0110, 2, b"Example Camera\0"),
            (0x0100, 3, &640u16.to_le_bytes()),
            (0x0101, 3, &480u16.to_le_bytes()),
            (0x0112, 3, &6u16.to_le_bytes()),
            (0x0132, 2, b"2001:10:20 00:00:00\0"),
            (0x8769, 4, &128u32.to_le_bytes()),
        ],
    );
    directory(
        &mut data,
        128,
        &[
            (0x9003, 2, b"2024:02:29 01:23:45\0"),
            (0xa002, 4, &4000u32.to_le_bytes()),
            (0xa003, 4, &3000u32.to_le_bytes()),
            (0xa433, 2, b"ABC\0"),
            (0xa434, 2, b"Prime\0"),
            (0x829a, 5, b"\x01\0\0\0\x7d\0\0\0"),
            (0x829d, 5, b"\x1c\0\0\0\x0a\0\0\0"),
            (0x8827, 3, &250u16.to_le_bytes()),
            (0x920a, 5, b"\x37\0\0\0\x0a\0\0\0"),
            (0xa405, 3, &24u16.to_le_bytes()),
        ],
    );
    data
}

fn iso_box(kind: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    [&((bytes.len() + 8) as u32).to_be_bytes()[..], kind, bytes].concat()
}

#[test]
fn matches_release_rows_and_prefers_original_capture_fields() {
    let tags = inspect(&photo()).unwrap();
    let text = tags.format(1536, Some("2026-01-02 03:04:05".into()), ".");
    let expected = [
        (tr!(ExifCamera), "ABC Example Camera"),
        (tr!(ExifLens), "ABC Prime"),
        (tr!(ExifDateTaken), "2024-02-29 01:23:45"),
        (
            tr!(ExifExposure),
            "1/125 s, f/2.8, ISO 250, 5.5 mm (24 mm eq)",
        ),
        (tr!(ExifDimensions), "4000 x 3000"),
        (tr!(ExifOrientation), "6"),
        (tr!(ExifFileSize), "1.5 KB"),
        (tr!(ExifDateModified), "2026-01-02 03:04:05"),
    ]
    .map(|(name, value)| format!("{name}: {value}"))
    .join("\n");
    assert_eq!(text, expected);
}

#[test]
fn rational_formatting_and_invalid_values() {
    let mut data = photo();
    let shutter = u32::from_le_bytes(data[198..202].try_into().unwrap()) as usize;
    data[shutter + 4..shutter + 8].fill(0);
    let mut tags = inspect(&data).unwrap();
    assert_eq!(tags.exposure(","), "f/2,8, ISO 250, 5,5 mm (24 mm eq)");
    tags.seconds = Some(1.032);
    tags.focal = None;
    assert_eq!(tags.exposure(","), "1,032 s, f/2,8, ISO 250, 24 mm eq");
    assert_eq!(file_size(1024 * 1024, ","), "1 MB");
    assert_eq!(file_size(1280, ","), "1,3 KB");
    assert_eq!(file_size(0, "."), "0 B");
    assert_eq!(modified(FILETIME::default()), None);
}

#[test]
fn reads_big_endian_ifd_and_rejects_missing_subdirectory() {
    let tiff = b"MM\0*\0\0\0\x08\0\x02\x01\x12\0\x03\0\0\0\x01\0\x08\0\0\x87\x69\0\x04\0\0\0\x01\xff\xff\xff\xff";
    assert_eq!(inspect(tiff).unwrap().orientation, 8);
    let mut data = photo();
    data[90..94].fill(0);
    let tags = inspect(&data).unwrap();
    assert_eq!((tags.width, tags.height), (640, 480));
    assert_eq!(tags.taken, "2001-10-20 00:00:00");
}

#[test]
fn jpeg_png_webp_and_jxl_share_tiff_fields() {
    let tiff = photo();
    let target = inspect(&tiff).unwrap();
    let exif = [b"Exif\0\0".as_slice(), &tiff].concat();
    let mut jpeg = b"\xff\xd8\xff\xe1\0\x05abc\xff\xe1".to_vec();
    jpeg.extend(((exif.len() + 2) as u16).to_be_bytes());
    jpeg.extend(&exif);
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x01IDATx\0\0\0\0".to_vec();
    png.extend((tiff.len() as u32).to_be_bytes());
    png.extend(b"eXIf");
    png.extend(&tiff);
    png.extend([0; 4]);
    let mut riff = b"WEBPVP8 \x01\0\0\0x\0EXIF".to_vec();
    riff.extend((exif.len() as u32).to_le_bytes());
    riff.extend(&exif);
    if riff.len() % 2 == 1 {
        riff.push(0);
    }
    let webp = [
        b"RIFF".as_slice(),
        &(riff.len() as u32).to_le_bytes(),
        &riff,
    ]
    .concat();
    let mut jxl = b"\0\0\0\x0cJXL \r\n\x87\n".to_vec();
    jxl.extend(iso_box(b"Exif", b"invalid data"));
    jxl.extend(iso_box(b"Exif", &[&[0u8; 8][..], &tiff].concat()));
    for data in [jpeg, png, webp, jxl] {
        assert_eq!(inspect(&data).unwrap(), target);
        assert_ne!(inspect(&data[..data.len() - 2]).as_ref(), Some(&target));
    }
}

#[test]
fn avif_joins_extents_and_rejects_external_or_oversized_items() {
    let mut image = iso_box(b"ftyp", b"avif\0\0\0\0");
    let tiff = photo();
    let payload = [b"\0\0\0\x06Exif\0\0".as_slice(), &tiff].concat();
    let offset = (image.len() + 8) as u32;
    image.extend(iso_box(b"mdat", &payload));
    let entry = iso_box(b"infe", b"\x02\0\0\0\0\x07\0\0Exif\0");
    let info = iso_box(b"iinf", &[b"\0\0\0\0\0\x01".as_slice(), &entry].concat());
    let assemble = |reference: u16, second: u32| {
        let mut location = b"\0\0\0\0\x44\0\0\x01\0\x07".to_vec();
        location.extend(reference.to_be_bytes());
        location.extend(2u16.to_be_bytes());
        for number in [offset, 25, offset + 25, second] {
            location.extend(number.to_be_bytes());
        }
        let items = iso_box(b"iloc", &location);
        let meta = iso_box(b"meta", &[&[0u8; 4][..], &items, &info].concat());
        [&image[..], &meta].concat()
    };
    let second = payload.len() as u32 - 25;
    let valid = assemble(0, second);
    assert_eq!(inspect(&valid), inspect(&tiff));
    assert_eq!(inspect(&assemble(1, second)), None);
    assert_eq!(inspect(&assemble(0, u32::MAX)), None);
    for n in 0..valid.len() {
        assert_eq!(inspect(&valid[..n]), None);
    }
}

#[test]
fn file_fields_survive_absent_metadata_and_placeholders_skip_content() {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    };
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/TitleBarIcon.png");
    let summary = summary(&image).unwrap();
    assert!(summary.contains(tr!(ExifFileSize)));
    assert!(summary.contains(tr!(ExifDateModified)));
    let path = std::env::temp_dir().join(format!("hdr-exif-guard-{}.tif", std::process::id()));
    let mut file = std::fs::File::create_new(&path).unwrap();
    std::io::Write::write_all(&mut file, &photo()).unwrap();
    drop(file);
    let local = read_local(&path, 0);
    let blocked = [FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS]
        .map(|attr| read_local(&path, attr.0));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(local.unwrap().camera, "ABC Example Camera");
    assert_eq!(blocked, [None, None]);
}

#[test]
fn jpeg_scan_and_untrusted_tiff_values_are_bounded() {
    let mut jpeg = b"\xff\xd8".to_vec();
    jpeg.resize(1 << 20, 0);
    let exif = [b"Exif\0\0".as_slice(), &photo()].concat();
    jpeg.extend(b"\xff\xe1");
    jpeg.extend(((exif.len() + 2) as u16).to_be_bytes());
    jpeg.extend(&exif);
    let mut source = Cursor::new(&jpeg);
    assert_eq!(containers::read(&mut source, jpeg.len() as u64), None);
    assert_eq!(source.position(), 1 << 20);

    let mut data = photo();
    // A huge ASCII count and an out-of-bounds sub-IFD must not prevent
    // valid fields in the main directory from being displayed.
    data[26..30].fill(0xff);
    data[90..94].fill(0xff);
    let tags = inspect(&data).unwrap();
    assert_eq!(tags.camera, "ABC");
    assert_eq!(tags.orientation, 6);
    assert_eq!(tags.lens, "");
    data[8..10].fill(0xff);
    assert_eq!(inspect(&data), None);
}

#[test]
fn heif_skips_out_of_bounds_exif_item_and_reads_next() {
    let mut image = iso_box(b"ftyp", b"avif\0\0\0\0");
    let tiff = photo();
    let payload = [b"\0\0\0\x06Exif\0\0".as_slice(), &tiff].concat();
    let offset = (image.len() + 8) as u32;
    image.extend(iso_box(b"mdat", &payload));
    let first = iso_box(b"infe", b"\x02\0\0\0\0\x07\0\0Exif\0");
    let second = iso_box(b"infe", b"\x02\0\0\0\0\x08\0\0Exif\0");
    let info = iso_box(
        b"iinf",
        &[b"\0\0\0\0\0\x02".as_slice(), &first, &second].concat(),
    );

    let assemble = |bad_extents: &[(u32, u32)]| {
        let mut location = b"\0\0\0\0\x44\0\0\x02".to_vec();
        // Item 7: out-of-bounds Exif item.
        location.extend(7u16.to_be_bytes());
        location.extend(0u16.to_be_bytes());
        location.extend((bad_extents.len() as u16).to_be_bytes());
        for &(pos, len) in bad_extents {
            location.extend(pos.to_be_bytes());
            location.extend(len.to_be_bytes());
        }
        // Item 8: valid Exif item.
        location.extend(8u16.to_be_bytes());
        location.extend(0u16.to_be_bytes());
        location.extend(1u16.to_be_bytes());
        location.extend(offset.to_be_bytes());
        location.extend((payload.len() as u32).to_be_bytes());

        let items = iso_box(b"iloc", &location);
        let meta = iso_box(b"meta", &[&[0u8; 4][..], &items, &info].concat());
        [&image[..], &meta].concat()
    };

    assert_eq!(
        inspect(&assemble(&[(offset, 10), (offset + 10, u32::MAX)])),
        inspect(&tiff)
    );
    assert_eq!(inspect(&assemble(&[(u32::MAX, 10)])), inspect(&tiff));
}

#[test]
fn truncated_tiff_ifd_keeps_complete_entries_before_eof() {
    let mut le = b"II*\0\x08\0\0\0".to_vec();
    le.extend(4u16.to_le_bytes());
    // 0x0100 ImageWidth = 1920 (SHORT)
    le.extend([
        0x00, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x80, 0x07, 0x00, 0x00,
    ]);
    // 0x0112 Orientation = 6 (SHORT)
    le.extend([
        0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00,
    ]);
    // Truncated 3rd entry before EOF.
    le.extend([0x01, 0x01, 0x03, 0x00, 0x01]);
    let tags = inspect(&le).unwrap();
    assert_eq!(tags.width, 1920);
    assert_eq!(tags.orientation, 6);

    let be = b"MM\0*\0\0\0\x08\0\x03\x01\x12\0\x03\0\0\0\x01\0\x08\0\0\x01\x00\0\x03\0\0\0";
    assert_eq!(inspect(be).unwrap().orientation, 8);

    // Complete IFD0 pointing to a truncated Exif sub-IFD.
    let mut sub = vec![0; 40];
    sub[..8].copy_from_slice(b"II*\0\x08\0\0\0");
    directory(
        &mut sub,
        8,
        &[
            (0x0112, 3, &6u16.to_le_bytes()),
            (0x8769, 4, &40u32.to_le_bytes()),
        ],
    );
    sub.extend(3u16.to_le_bytes());
    // 0x8827 ISO = 400 (SHORT)
    sub.extend([
        0x27, 0x88, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x90, 0x01, 0x00, 0x00,
    ]);
    // Truncated 2nd entry in sub-IFD.
    sub.extend([0x02, 0xa0, 0x04, 0x00]);
    let tags = inspect(&sub).unwrap();
    assert_eq!(tags.orientation, 6);
    assert_eq!(tags.iso, 400);
}
