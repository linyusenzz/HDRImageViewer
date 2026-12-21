//! Exercise the actual cache, upload and preview paths with unchanged bytes
//! under misleading, but supported, extensions.
use super::{tests::readback, *};
use crate::{cache::Key, decode::Container};
use std::{fs, path::Path};

fn compare(path: &Path, renamed: &Path, kind: Container, gain: bool) {
    fs::copy(path, renamed).unwrap();
    let mut r = Renderer::new(128, 64).unwrap();
    let mut show = |p: &Path| {
        let key = Key::read(p.to_owned()).unwrap();
        let prepared = key
            .prepare(&r.uploader(), None, || false)
            .unwrap()
            .ready()
            .unwrap();
        let mut cache = crate::cache::Cache::default();
        cache.insert(key.clone(), r.finish(*prepared));
        let warm = cache.thumbnail(&key).unwrap().bmp.clone();
        let texture = cache.take(&key).unwrap();
        assert_eq!(texture.kind, kind, "{p:?}");
        assert_eq!(texture.has_gain(), gain, "{p:?}");
        let signal = texture.signal();
        let size = texture.dimensions();
        let tag = texture.container();
        r.select(texture);
        let frame = readback(&r).unwrap();
        let copy = r.sdr_bitmap().unwrap();
        let cold = thumbnail::Preview::load(p, true, false, &|| false).unwrap();
        (size, signal, tag, frame, copy.pixels, warm, cold.bmp)
    };
    let expected = show(path);
    let actual = show(renamed);
    assert_eq!(expected.0, actual.0);
    assert_eq!(expected.1, actual.1);
    assert_eq!(expected.2, actual.2);
    assert!(expected.3 == actual.3, "FP16 view changed for {path:?}");
    assert!(expected.4 == actual.4, "SDR copy changed for {path:?}");
    assert!(
        expected.5 == actual.5,
        "Cached filmstrip changed for {path:?}"
    );
    assert!(
        expected.6 == actual.6,
        "Cold filmstrip changed for {path:?}"
    );
    fs::remove_file(renamed).unwrap();
}

#[test]
fn misnamed_radiance_decodes_through_the_native_reader() {
    let dir = std::env::temp_dir().join(format!("radiance-kind-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("像素.hdr");
    fs::write(
        &path,
        b"#?RGBE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n\x80\x80\x80\x81\x40\x20\x10\x84",
    )
    .unwrap();
    compare(&path, &dir.join("像素.png"), Container::Radiance, false);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires HDR_VIEWER_INTEGRATION codecs and D3D11"]
fn renamed_hdr_images_keep_the_same_source_and_output() {
    use Container::*;
    let input = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap());
    let dir = std::env::temp_dir().join(format!("hdr-kinds-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (name, ext, kind, gain) in [
        ("codecs/codec-Pq.jxl", "png", Jxl, false),
        ("codecs/codec-Hlg.jxl", "exr", Jxl, false),
        ("codecs/codec-Pq.exr", "jpg", Exr, false),
        ("codecs/codec-Hlg.avif", "jpg", Avif, false),
        ("codecs/codec-Pq.heic", "png", Heif, false),
        ("codecs/gainmap-Rgb.avif", "jpeg", Avif, true),
        ("codecs/ultrahdr-Rgb.jpg", "jxl", Jpeg, true),
        ("synthetic-hdr-pq-640x320.png", "avif", Png, false),
        ("thumbnails/transparent-bt709.png", "hdr", Png, false),
    ] {
        compare(
            &input.join(name),
            &dir.join(format!("改名.{ext}")),
            kind,
            gain,
        );
    }
    fs::remove_dir(dir).unwrap();
}
