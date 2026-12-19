//! D3D11 limits each Texture2D to 16,384 pixels per side. Keep original
//! pixel coordinates and pitch, including during export and inspection.
use super::*;
use crate::decode::{Strip, strips};

pub(super) struct Strips {
    // Identifies the upload across moves without keeping any source SRV alive.
    pub(super) identity: std::sync::Arc<()>,
    pub(super) axis: usize,
    pub(super) size: [u32; 2],
    pub(super) parts: Vec<(Strip, ID3D11ShaderResourceView)>,
    rasterizer: ID3D11RasterizerState,
}

impl Uploader {
    // Safety: data must borrow the complete validated image for this call.
    pub(super) unsafe fn upload_strips(
        &self,
        width: u32,
        height: u32,
        encoding: Encoding,
        data: &D3D11_SUBRESOURCE_DATA,
        deferred: &mut Option<ID3D11DeviceContext>,
    ) -> WinResult<Texture> {
        let axis = usize::from(height > width);
        let pitch = data.SysMemPitch as usize;
        let step = if axis == 0 {
            encoding.bytes_per_pixel()
        } else {
            pitch
        };
        let mut parts = Vec::new();
        let mut first = None;
        let mut bytes = 0;
        for strip in strips(width.max(height)) {
            // The bytes to the next row remain the original decoder pitch.
            // origin + extent never exceeds the source dimension.
            let mut size = [width, height];
            size[axis] = strip.extent;
            let part = D3D11_SUBRESOURCE_DATA {
                pSysMem: unsafe {
                    data.pSysMem
                        .cast::<u8>()
                        .add(strip.origin as usize * step)
                        .cast()
                },
                ..*data
            };
            let texture = unsafe { self.upload(size[0], size[1], encoding, &part, deferred)? };
            bytes += texture.bytes;
            parts.push((strip, texture.view.clone()));
            first.get_or_insert(texture);
        }
        let desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_BACK,
            DepthClipEnable: true.into(),
            ScissorEnable: true.into(),
            ..Default::default()
        };
        let rasterizer =
            unsafe { created(|out| self.device.CreateRasterizerState(&desc, Some(out)))? };
        let mut texture = first.ok_or(E_POINTER)?;
        texture.width = width as f32;
        texture.height = height as f32;
        texture.bytes = bytes;
        texture.strips = Some(Box::new(Strips {
            identity: std::sync::Arc::new(()),
            axis,
            size: [width, height],
            parts,
            rasterizer,
        }));
        Ok(texture)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Patch<'a> {
    pub view: &'a ID3D11ShaderResourceView,
    pub layout: [f32; 4],
    // Extent and origin in normalized coordinates of the complete plane.
    uv: [f32; 4],
}

impl<'a> Patch<'a> {
    pub fn full(view: &'a ID3D11ShaderResourceView, scene: &Scene) -> Self {
        Self {
            view,
            layout: scene.layout,
            uv: [1., 1., 0., 0.],
        }
    }

    pub fn map_to(self, gain: Self) -> [f32; 4] {
        [
            self.uv[0] / gain.uv[0],
            self.uv[1] / gain.uv[1],
            (self.uv[2] - gain.uv[2]) / gain.uv[0],
            (self.uv[3] - gain.uv[3]) / gain.uv[1],
        ]
    }
}

fn visit<'a>(
    scene: &Scene,
    view: &'a ID3D11ShaderResourceView,
    strips: Option<&'a Strips>,
    bounds: RECT,
    mut draw: impl FnMut(Patch<'a>, RECT),
) {
    let Some(strips) = strips else {
        draw(Patch::full(view, scene), bounds);
        return;
    };
    let axis = strips.axis;
    let length = strips.size[axis];
    let pixels = f64::from([scene.size.0, scene.size.1][axis]);
    let scale = f64::from(scene.layout[axis]) / f64::from(length);
    let position = |v: u32| f64::from(scene.layout[axis + 2]) + f64::from(v) * scale;
    // Use the exact same pixel-centre boundary on both sides. The halo
    // is filtered, but never composited twice.
    let edge = |v: u32| (position(v) * pixels - 0.5).ceil() as i32;
    for (strip, view) in &strips.parts {
        let mut start = [bounds.left, bounds.top];
        let mut end = [bounds.right, bounds.bottom];
        start[axis] = edge(strip.start).max(start[axis]);
        end[axis] = edge(strip.end).min(end[axis]);
        if start[axis] >= end[axis] {
            continue;
        }
        let rect = RECT {
            left: start[0],
            top: start[1],
            right: end[0],
            bottom: end[1],
        };
        let mut part = Patch::full(view, scene);
        part.layout[axis] = (f64::from(strip.extent) * scale) as f32;
        part.layout[axis + 2] = position(strip.origin) as f32;
        part.uv[axis] = strip.extent as f32 / length as f32;
        part.uv[axis + 2] = strip.origin as f32 / length as f32;
        draw(part, rect);
    }
}

pub(super) fn draw(
    context: &ID3D11DeviceContext,
    texture: &Texture,
    scene: &Scene,
    bounds: RECT,
    draw: impl Fn(Patch<'_>, Option<Patch<'_>>),
) {
    let base = texture.strips.as_deref();
    let gain = texture.gain.as_ref();
    let aux = gain.and_then(|g| g.strips.as_deref());
    let Some(state) = base.or(aux) else {
        draw(
            Patch::full(&texture.view, scene),
            gain.map(|g| Patch::full(&g.view, scene)),
        );
        return;
    };
    // Resolve all strip intersections in canvas space, then translate the
    // final scissor to the local render target (possibly just one pixel).
    let scissor = |rect: RECT| {
        let local = RECT {
            left: rect.left - bounds.left,
            top: rect.top - bounds.top,
            right: rect.right - bounds.left,
            bottom: rect.bottom - bounds.top,
        };
        unsafe { context.RSSetScissorRects(Some(&[local])) };
    };
    unsafe { context.RSSetState(&state.rasterizer) };
    visit(scene, &texture.view, base, bounds, |primary, region| {
        if let Some(gain) = gain {
            visit(scene, &gain.view, aux, region, |map, overlap| {
                scissor(overlap);
                draw(primary, Some(map));
            });
        } else {
            scissor(region);
            draw(primary, None);
        }
    });
    unsafe { context.RSSetState(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::output::ExportFormat;

    #[test]
    fn strip_limits_and_coverage() {
        for length in [16385, 20000, 65535, 65536, 131072] {
            let mut covered = 0;
            for part in strips(length) {
                assert_eq!(part.start, covered);
                assert!(part.extent <= crate::decode::TEXTURE_SIDE);
                assert!(part.origin + part.extent <= length);
                assert!(part.origin <= part.start && part.origin + part.extent >= part.end);
                covered = part.end;
            }
            assert_eq!(covered, length);
        }
        assert!(crate::decode::pixel_count(131073, 1, 4).is_err());
        assert!(crate::decode::pixel_count(20000, 20000, 4).is_err());
        assert!(crate::decode::pixel_count(0, 123, 8).is_err());
    }

    #[test]
    fn native_coordinates_survive_source_and_target_boundaries() {
        let mut r = Renderer::new(401, 320).unwrap();
        for (width, height) in [(16385, 7), (5, 20003), (65537, 4), (3, 131072)] {
            let pattern = |x: u32, y: u32| {
                [
                    ((x ^ y) & 1) as u8 * 255,
                    u8::from((x + y).is_multiple_of(3)) * 255,
                    u8::from((x + 2 * y).is_multiple_of(5)) * 255,
                    255,
                ]
            };
            let data = (0..height)
                .flat_map(|y| (0..width).flat_map(move |x| pattern(x, y)))
                .collect();
            let image = Image {
                width,
                height,
                pixels: Pixels::Rgba8(data),
            };
            r.load(&image).unwrap();
            assert_eq!(r.image_size(), Some((width, height)));
            assert_eq!(r.texture.as_ref().unwrap().bytes, image.texture_bytes());
            let verify = |rect: [u32; 4], bitmap: output::Bitmap| {
                let [x, y, w, h] = rect;
                assert_eq!(
                    (bitmap.width, bitmap.height, bitmap.pixels.len()),
                    (w, h, (w * h * 4) as usize)
                );
                for (i, &px) in bitmap.pixels.as_chunks::<4>().0.iter().enumerate() {
                    let (x, y) = (x + i as u32 % w, y + i as u32 / w);
                    let [red, g, b, a] = pattern(x, y);
                    assert_eq!(px, [b, g, red, a], "at {x},{y} in {width}x{height}");
                }
            };
            verify(
                [0, 0, width, height],
                r.batch_output(ExportFormat::Png).unwrap(),
            );
            for part in strips(width.max(height)).skip(1) {
                let area = if width > height {
                    [part.start - 5, 1, 11, 3]
                } else {
                    [0, part.start - 5, 3, 11]
                };
                verify(
                    area,
                    r.output_region(Some(area), ExportFormat::Png).unwrap(),
                );
            }
        }
        // A prior strip must not leave a restricted scissor rectangle behind.
        r.load(&Image {
            width: 7,
            height: 8,
            pixels: Pixels::Rgba8(vec![255; 7 * 8 * 4]),
        })
        .unwrap();
        assert!(r.sdr_bitmap().unwrap().pixels.iter().all(|&x| x == 255));
    }

    #[test]
    fn hdr_fit_zoom_and_split_have_no_holes() -> Result<(), String> {
        use crate::renderer::tests::readback_at;
        use crate::settings::Mode;
        let (width, height) = (20003, 64);
        let mut r = Renderer::new(401, 31)?;
        r.controls.prefs.mode = Mode::Alternate;
        r.load(&Image {
            width,
            height,
            pixels: Pixels::Half(
                [0x4000, 0x3c00, 0x3800, 0x3c00].repeat(width as usize * height as usize),
                0.,
            ),
        })?;
        let fit = r.scales().unwrap().0;
        for zoom in [1., 1. / fit, 5. / fit] {
            for strip in strips(width).skip(1) {
                let pan = (0.5 - strip.start as f32 / width as f32) * zoom;
                r.set_pan((if zoom == 1. { 0. } else { pan }, 0.));
                for split in [None, Some(0.5)] {
                    r.split = split;
                    let frame = readback_at(&r, zoom).unwrap();
                    let row = &frame[401 * 15..401 * 16];
                    assert!(
                        row.iter().all(|px| px[3] == 0x3c00 && px[0] > 0),
                        "gap at {zoom}x"
                    );
                    if split.is_none() {
                        let red = samples::half(row[0][0]);
                        assert!(
                            row.iter()
                                .all(|px| (samples::half(px[0]) - red).abs() < 0.01)
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires deployed OpenEXR and JPEG XL libraries"]
    fn panorama_files_and_native_preview() -> Result<(), String> {
        use crate::{
            cache::Key,
            decode,
            files::actions::{Destination, save_new},
            renderer::output::Codec,
        };
        let keep = std::env::var_os("HDR_VIEWER_PANORAMA_DIR").map(std::path::PathBuf::from);
        let dir = keep.clone().unwrap_or_else(|| {
            std::env::temp_dir().join(format!("hdr-panorama-{}", std::process::id()))
        });
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("source.bin");
        std::fs::write(&path, b"source").unwrap();
        let key = Key::read(path.clone())?;
        let mut r = Renderer::new(513, 48)?;
        let (width, height) = (20003, 128);
        let data = (0..width * height)
            .flat_map(|i| {
                let x = i % width;
                let y = i / width;
                [
                    if x % 17 < 8 { 0x4800 } else { 0x3800 },
                    if (x + y) % 2 == 0 { 0x3c00 } else { 0x4000 },
                    if y % 4 == 0 { 0xb000 } else { 0x3400 },
                    0x3c00,
                ]
            })
            .collect::<Vec<u16>>();
        r.load(&Image {
            width,
            height,
            pixels: Pixels::Half(data.clone(), 0.),
        })?;
        let mut loaded = Renderer::new(513, 48)?;
        for (name, format) in [
            ("A 全景", ExportFormat::Exr),
            ("B PQ", ExportFormat::Pq(Codec::Png)),
            ("C HLG", ExportFormat::Hlg(Codec::Jxl, 1000)),
            ("D SDR", ExportFormat::Png),
            ("E 16 bit", ExportFormat::Tiff),
            ("F Linear", ExportFormat::FloatTiff),
        ] {
            let output = dir.join(format!("{name}.{}", format.extension()));
            let bitmap = r.batch_output(format).map_err(|e| e.to_string())?;
            if format == ExportFormat::Exr {
                assert!(
                    bitmap
                        .pixels
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .zip(&data)
                        .all(|(&v, &target)| u16::from_le_bytes(v) == target)
                );
            }
            save_new(
                &key,
                Destination {
                    path: output.clone(),
                    format: Some(format),
                },
                Some(bitmap),
                &|| false,
            )?;
            let source = Key::read(output.clone())?;
            let prepared = source
                .prepare(&loaded.uploader(), None, || false)?
                .ready()
                .unwrap();
            let texture = loaded.finish(*prepared);
            assert_eq!(texture.dimensions(), (width, height));
            assert_eq!(texture.is_hdr(), format.hdr(), "{name}");
            loaded.select(texture);
            let small = decode::preview(&output)?;
            eprintln!(
                "panorama {name}: {width}x{height}, filmstrip {}x{}",
                small.width, small.height
            );
            if !matches!(format, ExportFormat::Hlg(Codec::Jxl, _)) {
                assert_eq!(small.width, 240);
            }
            let area = [strips(width).next().unwrap().end - 9, 4, 21, 5];
            let crop = loaded.output_region(Some(area), ExportFormat::Png).unwrap();
            assert_eq!((crop.width, crop.height), (21, 5));
            if format == ExportFormat::Exr {
                let patch = loaded.output_region(Some(area), format).unwrap();
                for (i, px) in patch.pixels.as_chunks::<8>().0.iter().enumerate() {
                    let offset =
                        ((area[1] as usize + i / 21) * width as usize + area[0] as usize + i % 21)
                            * 4;
                    for (c, &word) in px.as_chunks::<2>().0.iter().enumerate() {
                        assert_eq!(u16::from_le_bytes(word), data[offset + c]);
                    }
                }
            }
            if keep.is_none() {
                std::fs::remove_file(output).unwrap();
            }
        }
        std::fs::remove_file(path).unwrap();
        if keep.is_none() {
            std::fs::remove_dir(dir).unwrap();
        }
        Ok(())
    }

    #[test]
    fn gain_planes_sample_and_crop_in_independent_coordinates() {
        use crate::gain::{Metadata, Pair};
        let mut r = Renderer::new(401, 51).unwrap();
        for (w, m, vertical) in [
            (20004, 5001, false),
            (40006, 20003, false),
            (20003, 20003, true),
            (40006, 20003, true),
        ] {
            let size = |n| if vertical { (4, n) } else { (n, 4) };
            let plane = |n, base| {
                let (width, height) = size(n);
                let pixels = (0..width * height)
                    .flat_map(|i| {
                        let j = if vertical { i / width } else { i % width };
                        let code = if base {
                            255
                        } else {
                            ((j / 32) % 2 * 255) as u8
                        };
                        [code, code, code, 255]
                    })
                    .collect();
                Image {
                    width,
                    height,
                    pixels: Pixels::Rgba8(pixels),
                }
            };
            let image = Pair::combine(
                plane(w, true),
                plane(m, false),
                Metadata {
                    params: [[0.; 4], [1.; 4], [1.; 4], [0.; 4], [0.; 4]],
                    headroom: [0., 1.],
                    apple: false,
                    use_base: true,
                    base_gamut: 0.,
                    alternate_gamut: 0.,
                    rec709: false,
                    base_managed: false,
                },
            );
            r.load(&image).unwrap();
            assert_eq!(image.texture_bytes(), r.texture.as_ref().unwrap().bytes);
            let output = r.output_region(None, ExportFormat::FloatTiff).unwrap();
            for i in 0..w {
                let j = i * m / w;
                if !(4..28).contains(&(j % 32)) {
                    continue;
                }
                let idx = if vertical { i * 4 } else { i } as usize;
                let px = f32::from_le_bytes(output.pixels[idx * 16..][..4].try_into().unwrap());
                let want = 203. / 80. * if (j / 32) % 2 == 0 { 1. } else { 2. };
                assert!((px - want).abs() < 0.015, "{w}/{m} at {i}: {px} vs {want}");
            }
            let oversized = if vertical {
                [1, 9, 2, w - 19]
            } else {
                [9, 1, w - 19, 2]
            };
            assert!(r.jpeg_crop(oversized).is_err());
            // Keep the preserved crop within the 8192 px libuhdr limit while
            // still spanning both base and gain strip seams.
            let (origin, span) = (6_009, 8_192);
            let area = if vertical {
                [1, origin, 2, span]
            } else {
                [origin, 1, span, 2]
            };
            let crop = r.jpeg_crop(area).unwrap();
            assert_eq!((crop.base.width, crop.base.height), (area[2], area[3]));
            assert!(crop.base.pixels.iter().all(|&v| v == 255));
            let start = (u64::from(origin) * u64::from(m) / u64::from(w)) as u32;
            let length =
                (u64::from(origin + span) * u64::from(m)).div_ceil(u64::from(w)) as u32 - start;
            let expected = if vertical { (2, length) } else { (length, 2) };
            assert_eq!((crop.gain.width, crop.gain.height), expected);
            for (i, px) in crop.gain.pixels.as_chunks::<4>().0.iter().enumerate() {
                let j = start
                    + if vertical {
                        i as u32 / 2
                    } else {
                        i as u32 % length
                    };
                let code = ((j / 32) % 2 * 255) as u8;
                assert_eq!(*px, [code, code, code, 255]);
            }
        }
    }
}
