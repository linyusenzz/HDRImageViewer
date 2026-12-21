use super::*;
use std::{fs, io::Cursor};

fn atom_bytes(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [
        ((data.len() + 8) as u32).to_be_bytes().as_slice(),
        tag,
        data,
    ]
    .concat()
}

fn photo(attributes: &str, video: &[u8]) -> Vec<u8> {
    let xmp = format!(
        "http://ns.adobe.com/xap/1.0/\0<rdf:RDF xmlns:rdf='r' xmlns:Camera='c' xmlns:Item='i'><rdf:Description {attributes}</rdf:RDF>"
    );
    [
        [255, 216, 255, 225].as_slice(),
        &((xmp.len() + 2) as u16).to_be_bytes(),
        xmp.as_bytes(),
        &[255, 218, 0, 2, 255, 217],
        video,
    ]
    .concat()
}

#[test]
fn jpeg_declared_movie_range_must_be_valid() {
    let ftyp = atom_bytes(b"ftyp", b"isom0000");
    for (attr, pad) in [
        ("Camera:MotionPhoto='1' Camera:MicroVideoOffset='16'/>", 0),
        ("Camera:MotionPhoto='1' Camera:MicroVideoOffset=' 16 '/>", 0),
        (
            "Camera:MicroVideo='true' Camera:MotionPhotoVideoOffset=' +16 '/>",
            0,
        ),
        (
            "><Item:Item Item:Semantic='MotionPhoto' Item:Mime='video/mp4' Item:Length='16' Item:Padding='2'/></rdf:Description>",
            2,
        ),
    ] {
        let mut data = photo(attr, &ftyp);
        data.extend(vec![0; pad]);
        let size = data.len() as u64;
        assert_eq!(
            jpeg(&mut Cursor::new(&data), size),
            Span::from_tail(size, 16, pad as u64)
        );
        data.truncate(data.len() - pad - 1);
        assert_eq!(jpeg(&mut Cursor::new(&data), data.len() as u64), None);
    }
    for attr in [
        "Camera:MicroVideoOffset='16'/>",
        "Camera:MicroVideo='1' Camera:MicroVideoOffset=' -16 '/>",
        "Camera:MicroVideo='1' Camera:MicroVideoOffset=' 1 6 '/>",
        "Camera:MicroVideo='1' Camera:MicroVideoOffset='18446744073709551615'/>",
    ] {
        let data = photo(attr, &ftyp);
        assert_eq!(jpeg(&mut Cursor::new(&data), data.len() as u64), None);
    }
}

#[test]
fn jpeg_falls_back_to_signaled_microvideo_in_the_same_packet() {
    let ftyp = atom_bytes(b"ftyp", b"isom0000");
    // A stale container length starts one byte before the real ftyp header.
    for (signal, offset) in [
        ("MotionPhoto", "MicroVideoOffset"),
        ("MicroVideo", "MotionPhotoVideoOffset"),
    ] {
        let attrs = format!(
            "Camera:{signal}='1' Camera:{offset}='16'><Item:Item Item:Semantic='MotionPhoto' Item:Length='17'/></rdf:Description>"
        );
        let data = photo(&attrs, &ftyp);
        let size = data.len() as u64;
        assert_eq!(
            jpeg(&mut Cursor::new(data), size),
            Span::from_tail(size, 16, 0)
        );
    }
    for (signal, offset) in [(0, 16), (1, 19)] {
        let attrs = format!(
            "Camera:MotionPhoto='{signal}' Camera:MicroVideoOffset='{offset}'><Item:Item Item:Mime='video/mp4' Item:Length='17'/></rdf:Description>"
        );
        let data = photo(&attrs, &ftyp);
        assert_eq!(jpeg(&mut Cursor::new(&data), data.len() as u64), None);
    }
}

#[test]
fn jpeg_valid_container_precedes_a_valid_microvideo_offset() {
    let ftyp = atom_bytes(b"ftyp", b"isom0000");
    let data = photo(
        "Camera:MotionPhoto='1' Camera:MicroVideoOffset='16'><Item:Item Item:Mime='video/mp4' Item:Length='16' Item:Padding='16'/></rdf:Description>",
        &[ftyp.as_slice(), ftyp.as_slice()].concat(),
    );
    let size = data.len() as u64;
    assert_eq!(
        jpeg(&mut Cursor::new(data), size),
        Span::from_tail(size, 16, 16)
    );
}

#[test]
fn heif_requires_terminal_top_level_movie() {
    let ftyp = atom_bytes(b"ftyp", b"avif0000");
    let movie = atom_bytes(b"ftyp", b"isom0000");
    let mpvd = atom_bytes(b"mpvd", &movie);
    let read = |tail: &[u8]| {
        let data = [ftyp.as_slice(), tail].concat();
        heif(&mut Cursor::new(&data), data.len() as u64)
    };
    assert_eq!(read(&mpvd), Some(Span { start: 24, len: 16 }));
    assert_eq!(
        read(&[b"\0\0\0\x01mpvd".as_slice(), &32u64.to_be_bytes(), &movie].concat()),
        Some(Span { start: 32, len: 16 })
    );
    assert!(read(&atom_bytes(b"mdat", &mpvd)).is_none());
    assert!(read(&[mpvd.as_slice(), &ftyp].concat()).is_none());
    assert!(read(&mpvd[..22]).is_none());
    assert!(read(&[b"\0\0\0\0mpvd".as_slice(), &movie].concat()).is_none());
    assert!(
        read(
            &[
                b"\0\0\0\x01mpvd".as_slice(),
                &u64::MAX.to_be_bytes(),
                &movie
            ]
            .concat()
        )
        .is_none()
    );
}

#[test]
fn heic_extended_movie_brand_must_fit_the_mpvd_payload() {
    let heic = atom_bytes(b"ftyp", b"heic0000");
    for size in [0_u64, 16, 23, 24, 25, u64::MAX] {
        let movie = [
            b"\0\0\0\x01ftyp".as_slice(),
            &size.to_be_bytes(),
            b"isom0000",
        ]
        .concat();
        let data = [heic.as_slice(), &atom_bytes(b"mpvd", &movie)].concat();
        assert_eq!(
            heif(&mut Cursor::new(&data), data.len() as u64),
            (size == 24).then_some(Span { start: 24, len: 24 })
        );
    }
}

#[test]
fn movie_track_color_depth_and_dimensions() {
    let mut hvcc = [0; 23];
    hvcc[1] = 2;
    hvcc[12] = 153;
    hvcc[16..19].copy_from_slice(&[1, 2, 2]);
    let mut description = vec![0; 78];
    description[24..28].copy_from_slice(&[0x07, 0x80, 4, 0x38]);
    description.extend(atom_bytes(b"hvcC", &hvcc));
    description.extend(atom_bytes(b"colr", b"nclx\0\x09\0\x10\0\x09\x80"));
    let mut bytes = [vec![0; 8], atom_bytes(b"hvc1", &description)].concat();
    for tag in [b"stsd", b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
        bytes = atom_bytes(tag, &bytes);
    }
    let data = [
        atom_bytes(b"ftyp", b"qt  0000"),
        atom_bytes(b"mdat", &[0; 512]),
        bytes,
    ]
    .concat();
    let video = metadata::probe(
        &mut Cursor::new(&data),
        Span {
            start: 0,
            len: data.len() as u64,
        },
    )
    .unwrap()
    .summary();
    for text in [
        "HEVC Main 10",
        "4:2:0",
        "1920 × 1080",
        "10 bit",
        "PQ",
        "全范围",
        "9/16/9",
    ] {
        assert!(video.contains(text), "{video}");
    }
}

#[test]
fn jpeg_xmp_lossy_utf8_empty_padding_plus_length_and_multiple_items() {
    let ftyp = atom_bytes(b"ftyp", b"isom0000");
    let mut xmp = b"http://ns.adobe.com/xap/1.0/\0<rdf:RDF xmlns:rdf='r' xmlns:Item='i'><rdf:Description><Item:Item Item:Semantic='MotionPhoto' Item:Length=' +16 ' Item:Padding=''/></rdf:Description></rdf:RDF>".to_vec();
    xmp.extend_from_slice(&[0xff, 0xfe]);
    let data = [
        [255, 216, 255, 225].as_slice(),
        &((xmp.len() + 2) as u16).to_be_bytes(),
        &xmp,
        &[255, 218, 0, 2, 255, 217],
        &ftyp,
    ]
    .concat();
    let size = data.len() as u64;
    assert_eq!(
        jpeg(&mut Cursor::new(&data), size),
        Span::from_tail(size, 16, 0)
    );

    let mut padded = photo(
        "><Item:Item Item:Mime='video/mp4' Item:Length='+16' Item:Padding=' +2 '/></rdf:Description>",
        &ftyp,
    );
    padded.extend_from_slice(&[0, 0]);
    let size = padded.len() as u64;
    assert_eq!(
        jpeg(&mut Cursor::new(&padded), size),
        Span::from_tail(size, 16, 2)
    );

    let multi = photo(
        "><Item:Item Item:Semantic='MotionPhoto' Item:Length='17'/><Item:Item Item:Semantic='MotionPhotoVideo' Item:Length='+16' Item:Padding=''/></rdf:Description>",
        &ftyp,
    );
    let size = multi.len() as u64;
    assert_eq!(
        jpeg(&mut Cursor::new(&multi), size),
        Span::from_tail(size, 16, 0)
    );

    let bad_pad = photo(
        "><Item:Item Item:Semantic='MotionPhoto' Item:Length='16' Item:Padding='-2'/></rdf:Description>",
        &ftyp,
    );
    assert_eq!(jpeg(&mut Cursor::new(&bad_pad), bad_pad.len() as u64), None);
}

#[test]
fn video_metadata_bit_depth_brands_hdr_signal_and_unknown_hevc_profile() {
    let probe_track = |ftyp_body: &[u8], sample_tag: &[u8; 4], children: &[u8]| {
        let mut description = vec![0; 78];
        description[24..28].copy_from_slice(&[0x07, 0x80, 0x04, 0x38]);
        description.extend_from_slice(children);
        let mut bytes = [vec![0; 8], atom_bytes(sample_tag, &description)].concat();
        for tag in [b"stsd", b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
            bytes = atom_bytes(tag, &bytes);
        }
        let data = [atom_bytes(b"ftyp", ftyp_body), bytes].concat();
        metadata::probe(
            &mut Cursor::new(&data),
            Span {
                start: 0,
                len: data.len() as u64,
            },
        )
        .unwrap()
    };

    let mut hvcc = [0u8; 23];
    hvcc[1] = 9;
    hvcc[12] = 153;
    hvcc[16..19].copy_from_slice(&[1, 2, 2]);
    let hevc = probe_track(
        b"mp42\0\0\0\0isomiso2MP42ISO2\0\0\0\0",
        b"hvc1",
        &atom_bytes(b"hvcC", &hvcc),
    );
    assert_eq!(hevc.compatible_brands(), &["isom", "iso2", "MP42"][..]);
    let format = hevc.format();
    assert!(format.contains("HEVC · L5.1 · 4:2:0"), "{format}");
    assert!(!format.contains("  "), "{format}");
    assert!(hevc.prefer_float());
    assert!(!hevc.has_hdr_signal());

    let av1_8 = probe_track(
        b"mp42\0\0\0\0av01",
        b"av01",
        &atom_bytes(b"av1C", &[0x81, 0x04, 0x0c, 0x00]),
    );
    assert!(!av1_8.prefer_float());
    assert!(!av1_8.has_hdr_signal());
    assert!(av1_8.signal().contains("8 bit"));

    let av1_10 = probe_track(
        b"mp42\0\0\0\0av01",
        b"av01",
        &atom_bytes(b"av1C", &[0x81, 0x08, 0x4c, 0x00]),
    );
    assert!(av1_10.prefer_float());
    assert!(!av1_10.has_hdr_signal());
    assert!(av1_10.signal().contains("10 bit"));

    let av1_12_bt2020 = probe_track(
        b"mp42\0\0\0\0av01",
        b"av01",
        &[
            atom_bytes(b"av1C", &[0x81, 0x48, 0x60, 0x00]),
            atom_bytes(b"colr", b"nclx\0\x09\0\x0e\0\x09\0"),
        ]
        .concat(),
    );
    assert!(av1_12_bt2020.has_hdr_signal());
    assert!(av1_12_bt2020.signal().contains("12 bit"));

    let vp9_10 = probe_track(
        b"mp42\0\0\0\0vp09",
        b"vp09",
        &atom_bytes(b"vpcC", &[1, 0, 0, 0, 2, 41, 0xa2, 2, 2, 2, 0, 0]),
    );
    assert!(vp9_10.prefer_float());
    assert!(!vp9_10.has_hdr_signal());
    assert!(vp9_10.signal().contains("10 bit"));

    let vp9_pq = probe_track(
        b"mp42\0\0\0\0vp09",
        b"vp09",
        &atom_bytes(b"vpcC", &[1, 0, 0, 0, 2, 41, 0xa2, 9, 16, 9, 0, 0]),
    );
    assert!(vp9_pq.prefer_float());
    assert!(vp9_pq.has_hdr_signal());
    assert!(vp9_pq.signal().contains("PQ"));

    for length in [8, 9] {
        let children = [
            atom_bytes(b"vpcC", &[1, 0, 0, 0, 2, 41, 0xa2, 9, 16][..length]),
            atom_bytes(b"colr", b"nclx\0\x09\0\x10\0\x09"),
        ]
        .concat();
        let video = probe_track(b"mp42\0\0\0\0vp09", b"vp09", &children);
        assert!(video.signal().contains("10 bit"));
        assert!(video.signal().contains("PQ"));
        assert!(!video.signal().contains(tr!(LimitedRange)));
        assert!(!video.signal().contains(tr!(FullRange)));
    }

    let avcc_10 = [
        1, 110, 0, 41, 0xff, 0xe1, 0, 3, 0x67, 0x6e, 0x00, 1, 0, 2, 0x68, 0xce, 0xfd, 0xfa, 0xfa, 0,
    ];
    let avc_10 = probe_track(b"mp42\0\0\0\0avc1", b"avc1", &atom_bytes(b"avcC", &avcc_10));
    assert!(avc_10.prefer_float());
    assert!(!avc_10.has_hdr_signal());
    assert!(avc_10.signal().contains("10 bit"));

    let avcc_8 = [1, 77, 0, 41, 0xff, 0xe0, 0];
    let avc_8_bt2020 = probe_track(
        b"mp42\0\0\0\0avc1",
        b"avc1",
        &[
            atom_bytes(b"avcC", &avcc_8),
            atom_bytes(b"colr", b"nclx\0\x09\0\x01\0\x09\0"),
        ]
        .concat(),
    );
    assert!(!avc_8_bt2020.prefer_float());
    assert!(!avc_8_bt2020.has_hdr_signal());
    assert!(avc_8_bt2020.signal().contains("8 bit"));

    let avc_hlg = probe_track(
        b"mp42\0\0\0\0avc1",
        b"avc1",
        &[
            atom_bytes(b"avcC", &avcc_8),
            atom_bytes(b"colr", b"nclx\0\x09\0\x12\0\x09\0"),
        ]
        .concat(),
    );
    assert!(avc_hlg.prefer_float());
    assert!(avc_hlg.has_hdr_signal());
}

#[test]
fn prefers_embedded_then_mov_without_hydrating_offline_files() {
    let dir = std::env::temp_dir().join(format!("hdr-motion-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    // A JPEG can have a misleading suffix. Use the same kind as the decoder.
    let path = dir.join("photo.png");
    let video = atom_bytes(b"ftyp", b"isom0000");
    let data = photo(
        "Camera:MicroVideo='1' Camera:MicroVideoOffset='16'/>",
        &video,
    );
    let kind = Container::detect(&data);
    assert_eq!(kind, Container::Jpeg);
    fs::write(&path, data).unwrap();
    for ext in ["mp4", "mov"] {
        fs::write(path.with_extension(ext), &video).unwrap();
    }
    let key = Key::read(path).unwrap();
    assert!(find(&key, kind, || false).unwrap().embedded.is_some());
    assert!(find(&key, kind, || true).is_none());
    // Embedded scanning always runs on the already-opened image, even if the
    // cloud-placeholder check reports offline.
    let embedded = locate(&key, kind, true, |_| false, || false).unwrap();
    assert!(embedded.embedded.is_some() && !embedded.offline && embedded.video.is_some());

    // Sidecar probing respects skip_cloud when the sidecar is offline.
    let still = dir.join("still.jpg");
    fs::write(&still, [0xff, 0xd8, 0xff, 0xda, 0, 2, 0xff, 0xd9]).unwrap();
    for ext in ["mp4", "mov"] {
        fs::write(still.with_extension(ext), &video).unwrap();
    }
    let still_key = Key::read(still).unwrap();
    let offline_sidecar = locate(&still_key, Container::Jpeg, true, |_| false, || false).unwrap();
    assert!(
        matches!(offline_sidecar.clone().open_cancellable(|| true), Err(e) if e == tr!(LoadingCancelled))
    );
    assert!(
        offline_sidecar.embedded.is_none()
            && offline_sidecar.offline
            && offline_sidecar.video.is_none()
            && offline_sidecar.file.path.ends_with("still.mov")
    );
    let probed_sidecar = locate(&still_key, Container::Jpeg, false, |_| false, || false).unwrap();
    assert!(
        probed_sidecar.embedded.is_none()
            && !probed_sidecar.offline
            && probed_sidecar.video.is_some()
            && probed_sidecar.file.path.ends_with("still.mov")
    );
    let policy_sidecar =
        find_with_cloud_policy(&still_key, Container::Jpeg, false, || false).unwrap();
    assert!(
        policy_sidecar.embedded.is_none()
            && !policy_sidecar.offline
            && policy_sidecar.video.is_some()
    );
    for path in [
        &key.path,
        &key.path.with_extension("mov"),
        &key.path.with_extension("mp4"),
        &still_key.path,
        &still_key.path.with_extension("mov"),
        &still_key.path.with_extension("mp4"),
    ] {
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}
