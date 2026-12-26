//! Compact storage for large stills. Render the normal fit pass at the exact
//! viewport resolution, then release the source views. The cached FP16 surface
//! is only a presentation resource, never an input for analysis or export.
use super::*;

pub(super) enum State {
    Source,
    NeighbourOnly,
    Reloadable,
    Cached(Box<Frame>),
}

pub(super) struct Frame {
    size: (u32, u32),
    layout: [f32; 4],
    controls: Controls,
    fit: StoredView,
    actual: StoredView,
    actual_layout: [f32; 4],
}

struct StoredView {
    buffer: ID3D11Texture2D,
    origin: (u32, u32),
    size: (u32, u32),
}

impl StoredView {
    fn bytes(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1) * 8
    }
}

impl Prepared {
    pub fn enable_fit_cache(&mut self, local: impl FnOnce() -> bool) {
        use crate::cache::BUDGET;
        let bytes = self.texture.bytes;
        // A high-bit-depth photo can occupy over a quarter of the cache.
        // Medium uploads keep the source as long as they remain active.
        // A neighbour (including a prefetch) can use two exact views instead.
        if bytes > BUDGET / 4 && !self.texture.has_gain() && local() {
            self.texture.fit = if bytes > BUDGET / 2 {
                State::Reloadable
            } else {
                State::NeighbourOnly
            };
        }
    }
}

impl Texture {
    pub(crate) fn cached_frame(&self) -> bool {
        matches!(self.fit, State::Cached(_))
    }

    pub fn can_cache_fit(&self) -> bool {
        matches!(self.fit, State::Reloadable | State::NeighbourOnly)
    }

    // Count the two retained FP16 surfaces once each. Keep Texture::bytes
    // as the cost of a fresh upload, including the source strip overlap.
    pub fn cache_bytes(&self) -> u64 {
        match &self.fit {
            State::Cached(frame) => frame.fit.bytes() + frame.actual.bytes(),
            _ => self.bytes,
        }
    }
}

impl Renderer {
    pub fn can_cache_active(&self) -> bool {
        self.texture
            .as_ref()
            .is_some_and(|t| matches!(t.fit, State::Reloadable) && self.fit_saves_memory(t))
    }
    pub fn has_fit_frame(&self) -> bool {
        self.texture.as_ref().is_some_and(Texture::cached_frame)
    }

    pub(super) fn source_texture(&self) -> WinResult<&Texture> {
        self.texture
            .as_ref()
            .filter(|t| !t.cached_frame())
            .ok_or_else(|| E_POINTER.into())
    }

    pub fn fit_needs_source(&self) -> bool {
        let Some(
            texture @ Texture {
                fit: State::Cached(frame),
                ..
            },
        ) = self.texture.as_ref()
        else {
            return false;
        };
        let mut current = self.controls;
        // Keyboard, filmstrip and other UI settings do not change display pixels.
        current.prefs = crate::settings::Preferences {
            mode: current.prefs.mode,
            clip: current.prefs.clip,
            ..frame.controls.prefs
        };
        self.size != frame.size
            || self.layout(texture, 1.) != frame.layout
            || current != frame.controls
            || self.heatmap
            || self.split.is_some()
    }

    // Restoring the same file must keep any zoom and pan entered during decode.
    pub fn restore_source(&mut self, prepared: Prepared) -> Result<(), String> {
        if !self.has_fit_frame() || self.image_size() != Some(prepared.texture.dimensions()) {
            return Err(tr!(FileChanged).into());
        }
        self.clear_previews();
        self.texture = Some(self.finish(prepared));
        Ok(())
    }

    pub fn cache_active_fit(&mut self) {
        if !self.can_cache_active() || self.video.is_some() || self.heatmap || self.split.is_some()
        {
            return;
        }
        if let Some(mut texture) = self.texture.take() {
            // The existing panorama reduction is valid for the same upload.
            // Release it only once the compact frame has taken its place.
            if self.cache_fit(&mut texture) {
                self.clear_previews();
            } else {
                // Do not retry failed allocations on every idle timer.
                texture.fit = State::Source;
            }
            self.texture = Some(texture);
        }
    }

    // A window resize can make the two scRGB frames affordable again. Check
    // geometry before scheduling idle work, without changing reloadability.
    fn fit_saves_memory(&self, texture: &Texture) -> bool {
        let bytes = u64::from(self.size.0) * u64::from(self.size.1) * 8;
        if bytes > texture.bytes / 4 {
            return false;
        }
        let (w, h) = self.extents(texture, 1.);
        w * (self.size.0 as f32) >= 1. && h * (self.size.1 as f32) >= 1.
    }

    pub fn cache_fit(&self, texture: &mut Texture) -> bool {
        if self.pair.is_some() || !texture.can_cache_fit() || !self.fit_saves_memory(texture) {
            return false;
        }
        let layout = self.layout(texture, 1.);
        // On allocation failure retain the complete original texture.
        let Ok((view, frame)) = self.make_fit_frame(texture, layout) else {
            return false;
        };
        texture.strips = None;
        texture.samples = None;
        texture.chroma = None;
        texture.view = view;
        texture.fit = State::Cached(Box::new(frame));
        true
    }

    fn make_fit_frame(
        &self,
        texture: &Texture,
        layout: [f32; 4],
    ) -> WinResult<(ID3D11ShaderResourceView, Frame)> {
        // fit_rect snaps the image to pixel edges. Discard the transparent
        // letterbox, which can occupy almost the whole canvas for panoramas.
        let (width, height) = self.size;
        let fit_size = (
            (layout[0] * width as f32).round() as u32,
            (layout[1] * height as f32).round() as u32,
        );
        let mut scratch = None;
        let fit_view = self.render_cached_view(texture, layout, fit_size, &mut scratch, None)?;
        // Ctrl+1 and the actual-size menu are common immediately after a long
        // pause. Render exactly the same centred source view as either command.
        let fit = (self.size.0 as f32 / texture.width).min(self.size.1 as f32 / texture.height);
        let (w, h) = self.extents(texture, 1. / fit);
        let actual_layout = [w, h, offset(w, 0.), offset(h, 0.)];
        // An odd difference at 1:1 puts both boundaries through pixel centres.
        // Exclude only whole rows or columns strictly outside the picture.
        let (iw, ih) = texture.dimensions();
        let actual_size = (
            width - 2 * (width.saturating_sub(iw) / 2),
            height - 2 * (height.saturating_sub(ih) / 2),
        );
        // The 1:1 snapshot is used only as a copy source at centred 100%.
        // Let the driver put it in shared memory. Both copies
        // stay on the immediate context, without Map or a CPU wait. Keep
        // the fit view resident for navigation, resize and shader sampling.
        let copy_only = self.scene_buffer(actual_size, true).ok();
        let actual =
            self.render_cached_view(texture, actual_layout, actual_size, &mut scratch, copy_only)?;
        let view = unsafe {
            if self.fit_shader.get().is_none() {
                let shader = created(|out| {
                    self.device.CreatePixelShader(
                        include_bytes!("../../shaders/Fit.PS.cso"),
                        None,
                        Some(out),
                    )
                })?;
                let _ = self.fit_shader.set(shader);
            }
            created(|out| {
                self.device
                    .CreateShaderResourceView(&fit_view.buffer, None, Some(out))
            })?
        };
        Ok((
            view,
            Frame {
                size: self.size,
                layout,
                controls: self.controls,
                fit: fit_view,
                actual,
                actual_layout,
            },
        ))
    }

    fn render_cached_view(
        &self,
        texture: &Texture,
        layout: [f32; 4],
        size: (u32, u32),
        scratch: &mut Option<ID3D11Texture2D>,
        copy_only: Option<ID3D11Texture2D>,
    ) -> WinResult<StoredView> {
        // Rendering into a shifted viewport can perturb shader interpolation.
        // Render at exactly the on-screen coordinates, then make a GPU copy
        // and reuse the full viewport allocation for the second projection.
        let canvas = match scratch.take() {
            Some(buffer) => buffer,
            None => self.scene_buffer(self.size, false)?,
        };
        let target =
            unsafe { created(|out| self.device.CreateRenderTargetView(&canvas, None, Some(out)))? };
        unsafe { self.context.ClearRenderTargetView(&target, &[0.; 4]) };
        self.render_to(
            &target,
            texture,
            Scene {
                size: self.size,
                layout,
                controls: self.controls,
                split: None,
                clean: false,
                export: None,
            },
        )?;
        let origin = ((self.size.0 - size.0) / 2, (self.size.1 - size.1) / 2);
        let buffer = if size == self.size && copy_only.is_none() {
            canvas
        } else {
            let cropped = match copy_only {
                Some(buffer) => buffer,
                None => self.scene_buffer(size, false)?,
            };
            let rect = D3D11_BOX {
                left: origin.0,
                top: origin.1,
                front: 0,
                right: origin.0 + size.0,
                bottom: origin.1 + size.1,
                back: 1,
            };
            unsafe {
                self.context
                    .CopySubresourceRegion(&cropped, 0, 0, 0, 0, &canvas, 0, Some(&rect));
            }
            *scratch = Some(canvas);
            cropped
        };
        Ok(StoredView {
            buffer,
            origin,
            size,
        })
    }

    pub fn fit_exact(&self, zoom: f32) -> bool {
        let Some(texture) = &self.texture else {
            return false;
        };
        let State::Cached(frame) = &texture.fit else {
            return false;
        };
        !self.fit_needs_source()
            && (zoom == 1. || self.layout(texture, zoom) == frame.actual_layout)
    }

    pub(super) fn draw_fit(
        &self,
        texture: &Texture,
        frame: &Frame,
        zoom: f32,
        back: &ID3D11Texture2D,
        target: &ID3D11RenderTargetView,
    ) -> WinResult<()> {
        let context = &self.context;
        unsafe {
            let layout = self.layout(texture, zoom);
            if self.size == frame.size && (layout == frame.layout || layout == frame.actual_layout)
            {
                // render_frame has already cleared the bars. Copy the exact
                // scRGB pixels back at their original position.
                let source = if layout == frame.layout {
                    &frame.fit
                } else {
                    &frame.actual
                };
                context.CopySubresourceRegion(
                    back,
                    0,
                    source.origin.0,
                    source.origin.1,
                    0,
                    &source.buffer,
                    0,
                    None,
                );
                return Ok(());
            }
            // Only used while the loader is restoring full image data. The first
            // two float4 entries match the Fit shader's Transform buffer.
            let mut constants = Constants::default();
            // The fit image now fills its stored texture, even on a resize.
            constants.gain_map[0] = [1., 1., 0., 0.];
            constants.gain_map[1] = layout;
            self.write_constants(&constants)?;
            context.PSSetShader(self.fit_shader.get().ok_or(E_POINTER)?, None);
            context.PSSetShaderResources(0, Some(&[Some(texture.view.clone())]));
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.size.0 as f32,
                Height: self.size.1 as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]));
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::output::ExportFormat;
    use crate::renderer::tests::{readback, readback_at};
    use crate::settings::Mode;

    fn panorama() -> Image {
        let (width, height) = (20003, 81);
        let pixels = (0..width * height)
            .flat_map(|i| {
                let x = i % width;
                // Linear FP16 with negative components, highlights and detail which
                // cannot be recovered from a fit-sized view.
                [
                    if x % 2 == 0 { 0x4a00 } else { 0x4000 },
                    0xb400,
                    0x3400 + (x % 1024) as u16,
                    0x3c00,
                ]
            })
            .collect();
        Image {
            width,
            height,
            has_alpha: true,
            pixels: Pixels::Half(pixels, 0.),
        }
    }

    #[test]
    fn fit_is_exact_and_full_source_is_required_for_output_and_analysis() {
        let mut r = Renderer::new(701, 83).unwrap();
        let image = panorama();
        r.controls.prefs.mode = Mode::Alternate;
        r.load(&image).unwrap();
        let expected = readback(&r).unwrap();
        let actual_zoom = 1. / r.scales().unwrap().0;
        let actual = readback_at(&r, actual_zoom).unwrap();
        let rect = Some([6900, 10, 61, 31]);
        let original = r.output_region(rect, ExportFormat::Exr).unwrap().pixels;
        r.texture.as_mut().unwrap().fit = State::Reloadable;
        r.cache_active_fit();
        assert!(r.has_fit_frame());
        assert!(r.texture.as_ref().unwrap().strips.is_none());
        assert_eq!(r.image_size(), Some((20003, 81)));
        assert!(!r.fit_needs_source());
        assert!(!r.fit_exact(2.0));
        assert!(r.fit_exact(1.0));
        assert!(r.fit_exact(actual_zoom));
        assert_eq!(actual, readback_at(&r, actual_zoom).unwrap());
        assert!(r.sdr_bitmap().is_err());
        assert!(r.output_region(rect, ExportFormat::Exr).is_err());
        assert!(r.capture(1., None).is_err());
        r.trim_allocations();
        assert_eq!(expected, readback(&r).unwrap());
        r.controls.prefs.wheel_zoom = true;
        assert!(!r.fit_needs_source());
        r.controls.prefs.clip = !r.controls.prefs.clip;
        assert!(r.fit_needs_source());
        r.controls.prefs.clip = !r.controls.prefs.clip;
        r.controls.display.peak += 1.;
        assert!(r.fit_needs_source());
        r.controls.display.peak -= 1.;
        r.split = Some(0.5);
        assert!(r.fit_needs_source());
        r.split = None;
        r.resize(565, 71).unwrap();
        assert!(r.fit_needs_source());
        let zoom = 1. / r.scales().unwrap().0;
        r.set_pan((0.25, 0.));
        let transient = readback_at(&r, zoom).unwrap();
        assert!(transient.iter().all(|p| p[0] > 0x3c00 && p[3] == 0x3c00));
        let wrong = r
            .uploader()
            .prepare(&Image {
                width: 1,
                height: 1,
                has_alpha: true,
                pixels: Pixels::Rgba8(vec![0; 4]),
            })
            .unwrap();
        assert!(r.restore_source(wrong).is_err());
        assert!(r.has_fit_frame());
        let full = r.uploader().prepare(&image).unwrap();
        r.restore_source(full).unwrap();
        assert_eq!(r.pan(), (0.25, 0.));
        let restored = readback_at(&r, zoom).unwrap();
        assert_ne!(transient, restored);
        assert_eq!(
            r.output_region(rect, ExportFormat::Exr).unwrap().pixels,
            original
        );
        assert!(r.capture(zoom, None).is_ok());
        r.load(&image).unwrap();
        r.set_pan((0.25, 0.));
        assert_eq!(restored, readback_at(&r, zoom).unwrap());
    }

    #[test]
    fn cache_requires_large_reloadable_source_and_sufficient_savings() {
        let mut r = Renderer::new(16, 16).unwrap();
        let image = Image {
            width: 16,
            height: 16,
            has_alpha: true,
            pixels: Pixels::Rgba8(vec![128; 16 * 16 * 4]),
        };
        let mut p = r.uploader().prepare(&image).unwrap();
        p.enable_fit_cache(|| panic!("small images should skip file system checks"));
        assert!(matches!(p.texture.fit, State::Source));
        let nominal = crate::cache::BUDGET / 2 + 1;
        p.texture.bytes = nominal;
        p.enable_fit_cache(|| false);
        assert!(matches!(p.texture.fit, State::Source));
        p.enable_fit_cache(|| true);
        let mut t = r.finish(p);
        t.bytes = image.texture_bytes();
        r.cache_fit(&mut t);
        assert!(!t.cached_frame());
        t.bytes = nominal;
        r.cache_fit(&mut t);
        assert!(t.cached_frame());
        assert_eq!(t.bytes, nominal);
        r.select(t);
        assert!(r.has_fit_frame());
        r.clear();
        assert!(!r.has_fit_frame());
    }

    #[test]
    fn cropped_views_match_both_axes_and_half_pixel_actual_boundaries() {
        // The panel rounds to 91 × 90 pixels with a fractional DPI scale.
        // At 100%, an odd margin puts the first and last pixel centres on
        // the edge. Compare the entire back buffer including both margins.
        let mut r = Renderer::new(91, 90).unwrap();
        r.set_panel((60.5, 60.25), 1.5, 1.5).unwrap();
        for (width, height, fit_size, actual_size) in [
            (321, 11, (91, 3), (91, 12)),
            (12, 321, (3, 90), (13, 90)),
            (321, 4, (91, 1), (91, 4)),
            (4, 321, (1, 90), (5, 90)),
        ] {
            let image = Image {
                width,
                height,
                has_alpha: true,
                pixels: Pixels::Half(
                    (0..width * height)
                        .flat_map(|i| [0x3c00 + (i % 2048) as u16, 0xb400, 0x4200, 0x3c00])
                        .collect(),
                    0.,
                ),
            };
            r.load(&image).unwrap();
            let zoom = 1. / r.scales().unwrap().0;
            let fit = readback(&r).unwrap();
            let actual = readback_at(&r, zoom).unwrap();
            assert!(fit.iter().any(|p| p[3] != 0));
            assert!(actual.iter().any(|p| p[3] != 0));
            let texture = r.texture.as_mut().unwrap();
            texture.bytes = crate::cache::BUDGET;
            texture.fit = State::Reloadable;
            r.cache_active_fit();
            let texture = r.texture.as_ref().unwrap();
            let State::Cached(frame) = &texture.fit else {
                panic!("failed to cache {width}x{height}");
            };
            for (view, expected) in [(&frame.fit, fit_size), (&frame.actual, actual_size)] {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { view.buffer.GetDesc(&mut desc) };
                assert_eq!(desc.Format, SURFACE);
                assert_eq!((desc.Width, desc.Height), expected);
                if std::ptr::eq(view, &frame.actual) {
                    assert_eq!(desc.Usage, D3D11_USAGE_STAGING);
                    assert_eq!(desc.BindFlags, 0);
                } else {
                    assert_eq!(desc.Usage, D3D11_USAGE_DEFAULT);
                    assert_ne!(desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32, 0);
                }
            }
            assert_eq!(
                texture.cache_bytes(),
                8 * u64::from(fit_size.0 * fit_size.1 + actual_size.0 * actual_size.1)
            );
            // Switch between the two sizes to catch stale pixels in bars.
            assert_eq!(readback_at(&r, zoom).unwrap(), actual);
            assert_eq!(readback(&r).unwrap(), fit);
            r.restore_source(r.uploader().prepare(&image).unwrap())
                .unwrap();
            assert_eq!(readback_at(&r, zoom).unwrap(), actual);
        }
    }

    #[test]
    fn subpixel_panorama_waits_for_a_larger_viewport() {
        let mut r = Renderer::new(240, 32).unwrap();
        let image = panorama();
        r.load(&image).unwrap();
        r.texture.as_mut().unwrap().fit = State::Reloadable;
        assert!(!r.can_cache_active());
        r.cache_active_fit();
        assert!(r.source_texture().is_ok());
        r.resize(248, 32).unwrap();
        assert!(r.can_cache_active());
        let expected = readback(&r).unwrap();
        r.cache_active_fit();
        assert_eq!(
            r.texture.as_ref().unwrap().cache_bytes(),
            248 * (1 + 32) * 8
        );
        assert_eq!(readback(&r).unwrap(), expected);
    }

    #[test]
    fn medium_photos_compact_as_neighbours_but_retain_the_active_source() {
        use crate::cache::{BUDGET, Cache, Key};
        let mut r = Renderer::new(67, 46).unwrap();
        let image = Image {
            width: 320,
            height: 240,
            has_alpha: true,
            pixels: Pixels::Half(
                (0..320 * 240)
                    .flat_map(|i| [0x3400 + (i % 2048) as u16, 0xb000, 0x4600, 0x3c00])
                    .collect(),
                0.,
            ),
        };
        // Use a small real GPU surface with a 12 MP nominal admission cost.
        let prepare = |bytes: u64| {
            let mut p = r.uploader().prepare(&image).unwrap();
            p.texture.bytes = bytes;
            p
        };
        let mut small = prepare(BUDGET / 4);
        small.enable_fit_cache(|| panic!("small texture checked storage"));
        assert!(!small.texture.can_cache_fit());
        let mut remote = prepare(BUDGET / 4 + 1);
        remote.enable_fit_cache(|| false);
        assert!(!remote.texture.can_cache_fit());
        let mut boundary = prepare(BUDGET / 2);
        boundary.enable_fit_cache(|| true);
        assert!(matches!(boundary.texture.fit, State::NeighbourOnly));
        let bytes = 4000 * 3000 * 8;
        let mut p = prepare(bytes);
        p.enable_fit_cache(|| true);
        r.select(r.finish(p));
        assert!(!r.can_cache_active());
        r.cache_active_fit();
        assert_eq!(r.source_texture().unwrap().cache_bytes(), bytes);
        let fit = readback(&r).unwrap();
        let zoom = 1. / r.scales().unwrap().0;
        let actual = readback_at(&r, zoom).unwrap();
        let mut cache = Cache::default();
        let key = Key::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/TitleBarIcon.png"),
        )
        .unwrap();
        cache.leave(key.clone(), r.texture.take().unwrap());
        // A large window can reject both views at 600 ms. Even when the
        // current source cannot compact, keep the later idle pass scheduled.
        r.resize(2000, 1501).unwrap();
        assert!(cache.compact(&r));
        assert_eq!(cache.remaining(), BUDGET - bytes);
        r.resize(67, 46).unwrap();
        assert!(!cache.compact(&r));
        assert_eq!(cache.remaining(), BUDGET - (61 + 67) * 46 * 8);
        r.select(cache.take(&key).unwrap());
        assert!(r.has_fit_frame());
        assert!(r.source_texture().is_err());
        assert_eq!(readback(&r).unwrap(), fit);
        assert_eq!(readback_at(&r, zoom).unwrap(), actual);
        assert!(r.capture(1., None).is_err());
        r.restore_source(r.uploader().prepare(&image).unwrap())
            .unwrap();
        assert!(r.capture(1., None).is_ok());
    }

    #[test]
    fn large_source_can_compact_after_a_window_shrink() {
        let mut r = Renderer::new(256, 192).unwrap();
        let image = Image {
            width: 256,
            height: 192,
            has_alpha: true,
            pixels: Pixels::Rgba8(vec![255; 256 * 192 * 4]),
        };
        r.load(&image).unwrap();
        r.texture.as_mut().unwrap().fit = State::Reloadable;
        assert!(!r.can_cache_active());
        r.cache_active_fit();
        assert!(!r.has_fit_frame());
        r.resize(80, 60).unwrap();
        assert!(r.can_cache_active());
        let expected = readback(&r).unwrap();
        r.cache_active_fit();
        assert!(r.has_fit_frame());
        assert_eq!(expected, readback(&r).unwrap());
    }

    #[test]
    fn compact_neighbour_keeps_its_full_upload_cost_and_invalidates_on_change() {
        use crate::cache::{BUDGET, Cache, Key};
        let renderer = Renderer::new(77, 39).unwrap();
        let source = Image {
            width: 80,
            height: 40,
            has_alpha: true,
            pixels: Pixels::Rgba8(vec![128; 80 * 40 * 4]),
        };
        let upload = renderer.uploader().prepare(&source).unwrap();
        let large = BUDGET - 1024 * 1024;
        // Use a nominal large source to enable compaction on a small fixture.
        let mut texture = renderer.finish(upload);
        texture.bytes = large;
        let key = Key::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../Assets/TitleBarIcon.png"),
        )
        .unwrap();
        let mut next = key.clone();
        next.path = "b.png".into();
        let mut cache = Cache::default();
        cache.remember_size(&next, large);
        cache.leave(key.clone(), texture);
        assert!(!cache.fits(&next, &[]));
        assert_eq!(cache.available_for(std::slice::from_ref(&key)), BUDGET);
        let mut updated = next.clone();
        updated.length += 1;
        assert!(cache.fits(&updated, &[]));

        let mut upload = renderer.uploader().prepare(&source).unwrap();
        upload.texture.bytes = large;
        upload.enable_fit_cache(|| true);
        let mut previous = renderer.finish(upload);
        assert!(renderer.cache_fit(&mut previous));
        assert!(!renderer.cache_fit(&mut previous));
        let resident = 77 * (38 + 39) * 8;
        assert_eq!(previous.cache_bytes(), resident);
        cache.leave(key.clone(), previous);
        assert_eq!(cache.remaining(), BUDGET - resident);
        assert!(cache.fits(&next, &[]));
        let mut texture = renderer.finish(renderer.uploader().prepare(&source).unwrap());
        texture.bytes = large;
        cache.insert(next.clone(), texture);
        assert_eq!(cache.remaining(), BUDGET - large - resident);
        assert!(cache.take(&key).is_some());
        assert!(!cache.fits(&key, &[]));
        assert!(cache.fits(&key, &[next]));
    }

    #[test]
    fn fine_bands_average_linear_light_at_panorama_fit() {
        let width = 20003;
        let height = 64;
        let mut r = Renderer::new(1430, 80).unwrap();
        r.controls.prefs.mode = Mode::Alternate;
        let image = Image {
            width,
            height,
            has_alpha: true,
            pixels: Pixels::Half(
                (0..width * height)
                    .flat_map(|i| {
                        if (i % width) % 8 < 4 {
                            [0x3c00, 0, 0, 0x3c00]
                        } else {
                            [0, 0x3c00, 0, 0x3c00]
                        }
                    })
                    .collect(),
                0.,
            ),
        };
        r.load(&image).unwrap();
        let pixels = readback(&r).unwrap();
        let mut worst = 0f64;
        let area = |x: f64| (x / 8.).floor() * 4. + (x % 8.).min(4.);
        let step = f64::from(width) / 1430.;
        for (i, pixel) in pixels[40 * 1430..41 * 1430].iter().enumerate() {
            let x = i as f64 * step;
            let expect = (area(x + step) - area(x)) / step;
            let value = f64::from(samples::half(pixel[0]));
            worst = worst.max((value - expect).abs());
        }
        assert!(worst < 0.003, "max absolute red channel error {worst}");
    }
}
