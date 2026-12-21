//! Compare WIC → native UNORM → D3D11 against exactly equivalent full-range
//! samples. The two ranges share 0, 1/3, 2/3 and 1 at both 8 and 16 bits.
use super::{
    output::{Codec, ExportFormat},
    tests::readback,
    *,
};
use crate::{color::Color, settings::Mode};
use png::{BitDepth, ColorType, Encoder, chunk};
use std::fs::File;

fn fixture(transfer: u8, narrow: bool, high: bool) -> Image {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "hdr-rgb-range-{}-{}.png",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut png = Encoder::new(File::create_new(&path).unwrap(), 32, 8);
    png.set_color(ColorType::Rgba);
    png.set_depth(if high {
        BitDepth::Sixteen
    } else {
        BitDepth::Eight
    });
    let mut writer = png.write_header().unwrap();
    let gamut = match transfer {
        16 | 18 => 9,
        13 => 12,
        _ => 1,
    };
    writer
        .write_chunk(chunk::cICP, &[gamut, transfer, 0, u8::from(!narrow)])
        .unwrap();
    let mut bytes = Vec::new();
    for y in 0..8 {
        for x in 0..32 {
            let level = ((x + y) % 4) as u8;
            let value = if narrow { 16 + 73 * level } else { 85 * level };
            let alpha = [255u8, 128, 0, 255][y % 4];
            if high {
                let rgb = u16::from(value) * if narrow { 256 } else { 257 };
                bytes.extend(
                    [rgb, rgb, rgb, u16::from(alpha) * 257]
                        .into_iter()
                        .flat_map(u16::to_be_bytes),
                );
            } else {
                bytes.extend([value, value, value, alpha]);
            }
        }
    }
    writer.write_image_data(&bytes).unwrap();
    writer.finish().unwrap();
    let image = crate::decode::load(&path);
    std::fs::remove_file(path).unwrap();
    image.unwrap()
}

#[test]
fn wic_ranges_agree_in_display_thumbnail_metering_and_export() {
    let mut renderer = Renderer::new(32, 8).unwrap();
    renderer.controls.prefs.mode = Mode::Alternate;
    for transfer in [1, 8, 13, 16, 18] {
        for high in [false, true] {
            let capture = |r: &mut Renderer, narrow| {
                let image = fixture(transfer, narrow, high);
                let bmp = thumbnail::Preview::from_image(&image).unwrap().bmp;
                r.load(&image).unwrap();
                let mut frames = Vec::new();
                for (w, h) in [(32, 8), (8, 2), (13, 4), (80, 20)] {
                    r.resize(w, h).unwrap();
                    frames.extend(readback(r).unwrap());
                }
                let meter = r.texture.as_ref().unwrap().samples.as_ref().map(|grid| {
                    grid.stats(
                        None,
                        2.,
                        if transfer == 18 { 12.5 } else { 0. },
                        false,
                        None,
                    )
                    .average
                });
                let sdr = r.output_region(None, ExportFormat::Png).unwrap().pixels;
                let hdr = match transfer {
                    16 => Some(ExportFormat::Pq(Codec::Png)),
                    18 => Some(ExportFormat::Hlg(Codec::Png, 1000)),
                    _ => None,
                }
                .map(|format| r.output_region(None, format).unwrap().pixels);
                (bmp, frames, meter, sdr, hdr)
            };
            let (a, f, m, s, h) = capture(&mut renderer, false);
            let (b, g, n, t, k) = capture(&mut renderer, true);
            let case = format!("transfer {transfer} high {high}");
            for (label, x, y) in [("filmstrip", &a[..], &b[..]), ("SDR", &s[..], &t[..])] {
                assert_eq!(x.len(), y.len());
                for (i, (&u, &v)) in x.iter().zip(y).enumerate() {
                    assert!(u.abs_diff(v) <= 1, "{case} {label} byte {i}: {u} vs {v}");
                }
            }
            for (i, px) in t.as_chunks::<4>().0.iter().enumerate() {
                assert_eq!(px[3], [255, 128, 0, 255][(i / 32) % 4], "{case} alpha {i}");
            }
            assert_eq!(f.len(), g.len());
            for (i, (u, v)) in f.iter().flatten().zip(g.iter().flatten()).enumerate() {
                let (u, v) = (samples::half(*u), samples::half(*v));
                assert!(
                    (u - v).abs() <= 0.002 * u.abs().max(1.),
                    "{case} display {i}: {u} vs {v}"
                );
            }
            if let (Some(m), Some(n)) = (m, n) {
                assert!(
                    (m - n).abs() <= 0.0001 * m.max(1.),
                    "{case} metering {m} vs {n}"
                );
            }
            if let (Some(h), Some(k)) = (h, k) {
                for (i, (u, v)) in h
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(k.as_chunks::<2>().0)
                    .enumerate()
                {
                    let (u, v) = (u16::from_le_bytes(*u), u16::from_le_bytes(*v));
                    assert!(u.abs_diff(v) <= 5, "{case} HDR word {i}: {u} vs {v}");
                }
            }
        }
    }
}

#[test]
fn filmstrip_converts_superwhite_before_clipping_to_srgb() {
    // Clipping the green code to 235 before the BT.2020 → BT.709 matrix
    // turns this pixel yellow, even though its sRGB red component is negative.
    let image = Image {
        width: 1,
        height: 1,
        has_alpha: true,
        pixels: Pixels::Encoded8(vec![214, 240, 16, 255], Color::png([9, 16, 0, 0])),
    };
    let bmp = thumbnail::Preview::from_image(&image).unwrap().bmp;
    let pixel = &bmp[bmp.len() - 4..];
    assert!(matches!(pixel, [0, 250..=255, 0, 255]), "{pixel:?}");
}

#[test]
fn linear_export_preserves_narrow_excursions_and_full_alpha() {
    let path = std::env::temp_dir().join(format!("linear-export-{}.png", std::process::id()));
    let mut png = Encoder::new(File::create_new(&path).unwrap(), 1, 1);
    png.set_color(ColorType::Rgba);
    png.set_depth(BitDepth::Sixteen);
    let mut writer = png.write_header().unwrap();
    writer.write_chunk(chunk::cICP, &[1, 8, 0, 0]).unwrap();
    writer
        .write_image_data(&[0, 0, 16, 0, 255, 255, 128, 0])
        .unwrap();
    writer.finish().unwrap();
    let mut r = Renderer::new(1, 1).unwrap();
    let key = crate::cache::Key::read(path.clone()).unwrap();
    let prepared = key
        .prepare(&r.uploader(), None, || false)
        .unwrap()
        .ready()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    let texture = r.finish(*prepared);
    assert!(matches!(
        texture.encoding,
        Encoding::Unorm { transfer: 0., .. }
    ));
    assert!(!texture.is_hdr());
    assert!(!ExportFormat::Pq(Codec::Png).accepts_source(&texture));
    r.select(texture);
    let alpha = 32768. / 65535.;
    let expected = [
        -16. / 219. * alpha,
        0.,
        (65535. / 256. - 16.) / 219. * alpha,
        1.,
    ];
    let out = r.output_region(None, ExportFormat::FloatTiff).unwrap();
    assert_eq!(out.pixels.len(), 16);
    for (word, expected) in out.pixels.as_chunks::<4>().0.iter().zip(expected) {
        let v = f32::from_le_bytes(*word);
        assert!((v - expected).abs() < 0.00001, "{v} vs {expected}");
    }
    for format in [ExportFormat::Exr, ExportFormat::Jxr] {
        let out = r.output_region(None, format).unwrap();
        assert_eq!(out.pixels.len(), 8);
        for (word, expected) in out.pixels.as_chunks::<2>().0.iter().zip(expected) {
            let v = samples::half(u16::from_le_bytes(*word));
            assert!((v - expected).abs() < 0.0005, "{v} vs {expected}");
        }
    }
    let sdr = fixture(13, false, true);
    r.load(&sdr).unwrap();
    assert!(r.output_region(None, ExportFormat::FloatTiff).is_err());
}

#[test]
#[ignore = "requires the transparent BT.709 reference PNG in HDR_VIEWER_INTEGRATION"]
fn tagged_png_matches_wic_sdr_light_at_both_reference_sizes() {
    let path = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_INTEGRATION").unwrap())
        .join("thumbnails/transparent-bt709.png");
    assert_eq!(
        crate::color::png_tags(File::open(&path).unwrap()),
        Some([1, 1, 0, 1])
    );
    let image = crate::decode::load(&path).unwrap();
    // WIC renders these PNG codes as sRGB even though cICP specifies BT.709.
    let expected = [200., 100., 50.].map(|code: f64| ((code / 255. + 0.055) / 1.055).powf(2.4));
    let mut r = Renderer::new(384, 96).unwrap();
    r.controls.prefs.mode = Mode::Alternate;
    r.load(&image).unwrap();
    let output = r.output_region(None, ExportFormat::Png).unwrap();
    for (x, alpha) in [(64, 0), (192, 128), (320, 255)] {
        let offset = (384 * 48 + x) * 4;
        assert_eq!(&output.pixels[offset..offset + 4], &[50, 100, 200, alpha]);
    }
    for (w, h) in [(384, 96), (96, 24)] {
        r.resize(w, h).unwrap();
        let frame = readback(&r).unwrap();
        let rgba = frame[((h / 2) * w + w * 5 / 6) as usize].map(samples::half);
        for (value, reference) in rgba.into_iter().zip(expected) {
            assert!(
                (f64::from(value) - reference).abs() < 0.001,
                "{w}x{h}: {rgba:?} vs {expected:?}"
            );
        }
        let [red, green, blue, _] = rgba;
        let nits = (red * 0.2126 + green * 0.7152 + blue * 0.0722) * 80.;
        eprintln!("WIC SDR opaque patch {w}x{h}: {rgba:?}, {nits} nits");
    }
}

#[test]
fn explicit_bt709_pixels_use_their_transfer_and_preserve_straight_alpha() {
    let mut r = Renderer::new(3, 1).unwrap();
    r.load(&Image {
        width: 3,
        height: 1,
        has_alpha: true,
        pixels: Pixels::Encoded8(
            [0, 128, 255]
                .into_iter()
                .flat_map(|a| [200, 100, 50, a])
                .collect(),
            Color::cicp(1, 1),
        ),
    })
    .unwrap();
    let output = r.output_region(None, ExportFormat::Png).unwrap();
    for (pixel, a) in output.pixels.as_chunks::<4>().0.iter().zip([0, 128, 255]) {
        assert_eq!(pixel[3], a);
        for (&v, expected) in pixel[..3].iter().zip([66, 114, 206]) {
            assert!(v.abs_diff(expected) <= 1, "{pixel:?}");
        }
    }
}
