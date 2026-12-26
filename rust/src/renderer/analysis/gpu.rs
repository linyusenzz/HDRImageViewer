//! On-demand histogram and CIE density reduction. Each pending request owns its
//! staging data even if navigation tears down the cached pipeline.
use super::*;

const ROW: u32 = 1024;
const GROUP: u32 = 256;
const METRIC_ROWS: u32 = 8;
// Enough for 96 MP camera images in one submission. Panorama-sized sources
// remain interruptible between groups without staging the entire image.
const MAX_TILES: usize = 32;
const LEVEL_ROWS: u32 = levels::CELLS as u32 / ROW;
const GAMUT_ROWS: u32 = (gamut::W as u32 * gamut::H as u32 * 5).div_ceil(ROW);

pub(super) struct Work {
    pub(super) tile: Region,
    pub(super) aggregate: Region,
    pub(super) last: bool,
    reduction: Reduction,
    pub(super) first: bool,
    record_base: u32,
    records: u32,
    scratch: u32,
}

// Always aggregate entire scanlines. That keeps every partial result in the
// same coordinate system as the old CPU band path, even for source crops.
pub(super) fn plan(first: Region, full: bool, reduction: Reduction) -> Vec<Work> {
    let mut work = Vec::new();
    let whole = first.whole();
    let (w, h) = first.size;
    if matches!(reduction, Reduction::Cpu) || w == 0 || h == 0 || first.origin.0 != whole.origin.0 {
        return work;
    }
    let columns = whole.size.0.div_ceil(w);
    if columns > MAX_TILES as u32 {
        return work;
    }
    let start = first.origin.1 - whole.origin.1;
    let rows = (whole.size.1 - start).min(h * (MAX_TILES as u32 / columns));
    let aggregate = Region {
        size: (whole.size.0, rows),
        ..first
    };
    // A small FP16 readback is cheaper than copying a full CIE diagram.
    if matches!(reduction, Reduction::WithGamut | Reduction::GamutOnly)
        && aggregate.size.0 * rows < 512 * 1024
    {
        return work;
    }
    let mut records = 0;
    let mut scratch = 0;
    let mut y = start;
    while y < start + rows {
        let mut x = 0;
        let mut height = 0;
        while x < whole.size.0 {
            let Ok(tile) = (if full {
                whole.tile(y, x)
            } else {
                whole.rows(y, BAND_PIXELS)
            }) else {
                return Vec::new();
            };
            let n = (tile.size.0 * tile.size.1).div_ceil(GROUP * GROUP);
            height = tile.size.1;
            x += tile.size.0;
            work.push(Work {
                tile,
                aggregate,
                reduction,
                first: work.is_empty(),
                last: false,
                record_base: records,
                records: 0,
                scratch: 0,
            });
            records += n;
            scratch = scratch.max(n);
        }
        y += height;
    }
    if let Some(last) = work.last_mut() {
        last.last = true;
    }
    for tile in &mut work {
        tile.records = records;
        tile.scratch = scratch;
    }
    work
}

struct Gamut {
    shader: ID3D11ComputeShader,
    lut: ID3D11ShaderResourceView,
}

pub(super) struct Summary {
    pub(super) stats: Statistics,
    pub(super) gamut: Option<([u32; 28], Vec<u32>)>,
}

impl Gamut {
    fn new(d: &ID3D11Device) -> WinResult<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: gamut::TABLE_WIDTH as u32,
            Height: gamut::H as u32 + 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32_UINT,
            SampleDesc: SAMPLE,
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        // SAFETY: immutable diagram data spans the full texture through upload.
        unsafe {
            let shader = created(|out| {
                d.CreateComputeShader(
                    include_bytes!("../../../shaders/Gamut.CS.cso"),
                    None,
                    Some(out),
                )
            })?;
            let data = gamut::compute_table();
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: data.as_ptr().cast(),
                SysMemPitch: desc.Width * 4,
                SysMemSlicePitch: 0,
            };
            let table = created(|out| d.CreateTexture2D(&desc, Some(&init), Some(out)))?;
            Ok(Self {
                shader,
                lut: created(|out| d.CreateShaderResourceView(&table, None, Some(out)))?,
            })
        }
    }
}

pub(in crate::renderer) struct Pipeline {
    gamut: Option<WinResult<Gamut>>,
    shader: ID3D11ComputeShader,
    constants: ID3D11Buffer,
    lut: ID3D11ShaderResourceView,
    white: u32,
    dest: ID3D11Texture2D,
    output: ID3D11UnorderedAccessView,
    staging: Arc<ID3D11Texture2D>,
    rows: u32,
}

pub(super) struct Readback {
    gamut: bool,
    metrics_only: bool,
    #[cfg(test)]
    rows: u32,
    data: Arc<ID3D11Texture2D>,
    records: u32,
}

fn descriptor(rows: u32, staging: bool) -> D3D11_TEXTURE2D_DESC {
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: ROW,
        Height: rows,
        Format: DXGI_FORMAT_R32_UINT,
        MipLevels: 1,
        ArraySize: 1,
        SampleDesc: SAMPLE,
        ..Default::default()
    };
    if staging {
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    } else {
        desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS.0 as u32;
    }
    desc
}

impl Pipeline {
    fn staging(d: &ID3D11Device, rows: u32) -> WinResult<Arc<ID3D11Texture2D>> {
        unsafe {
            created(|out| d.CreateTexture2D(&descriptor(rows, true), None, Some(out))).map(Arc::new)
        }
    }

    fn new(d: &ID3D11Device, rows: u32, white: f32) -> WinResult<Self> {
        let bins = Statistics::bins(white);
        let table = D3D11_TEXTURE2D_DESC {
            Width: 256,
            Height: 256,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8_UINT,
            SampleDesc: SAMPLE,
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        assert_eq!(bins.len(), 65536);
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bins.as_ptr().cast(),
            SysMemPitch: 256,
            SysMemSlicePitch: 0,
        };
        let constants = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        // SAFETY: the full FP16-indexed lookup table stays alive through CreateTexture2D.
        unsafe {
            let shader = created(|out| {
                d.CreateComputeShader(
                    include_bytes!("../../../shaders/Histogram.CS.cso"),
                    None,
                    Some(out),
                )
            })?;
            let table = created(|out| d.CreateTexture2D(&table, Some(&init), Some(out)))?;
            let dest = created(|out| d.CreateTexture2D(&descriptor(rows, false), None, Some(out)))?;
            Ok(Self {
                shader,
                rows,
                white: white.to_bits(),
                gamut: None,
                constants: created(|out| d.CreateBuffer(&constants, None, Some(out)))?,
                lut: created(|out| d.CreateShaderResourceView(&table, None, Some(out)))?,
                output: created(|out| d.CreateUnorderedAccessView(&dest, None, Some(out)))?,
                dest,
                staging: Self::staging(d, rows)?,
            })
        }
    }
}

impl Renderer {
    pub(super) fn reduce_histogram(
        &self,
        texture: &ID3D11Texture2D,
        origin: (u32, u32),
        white: f32,
        work: &Work,
    ) -> WinResult<Readback> {
        let region = work.tile;
        let size = region.size;
        let gamut = matches!(work.reduction, Reduction::WithGamut | Reduction::GamutOnly);
        let histogram = !matches!(work.reduction, Reduction::GamutOnly);
        let metrics_only = matches!(work.reduction, Reduction::Metrics);
        let pixels = u64::from(size.0) * u64::from(size.1);
        if pixels == 0 || pixels > u64::from(BAND_PIXELS) {
            return Err(E_INVALIDARG.into());
        }
        let groups = (pixels as u32).div_ceil(GROUP);
        let records = if histogram { work.records } else { 0 };
        let level_row = 1 + records.div_ceil(ROW / 4);
        let gamut_row = level_row
            + if metrics_only {
                METRIC_ROWS
            } else if histogram {
                LEVEL_ROWS
            } else {
                0
            };
        let rows = gamut_row + if gamut { GAMUT_ROWS } else { 0 };
        // Scratch holds temporary per-256-pixel records and is never mapped.
        let capacity = rows + if histogram { work.scratch } else { 0 };
        let mut pool = self.histogram.borrow_mut();
        if pool
            .as_ref()
            .is_none_or(|p| p.rows < capacity || p.white != white.to_bits())
        {
            if !work.first {
                return Err(E_INVALIDARG.into());
            }
            *pool = Some(Pipeline::new(&self.device, capacity, white)?);
        }
        let p = pool.as_mut().unwrap();
        let density = if gamut {
            Some(
                p.gamut
                    .get_or_insert_with(|| Gamut::new(&self.device))
                    .as_ref()
                    .map_err(Clone::clone)?,
            )
        } else {
            None
        };
        if Arc::strong_count(&p.staging) > 1 {
            p.staging = Pipeline::staging(&self.device, p.rows)?;
        }
        let c = &self.context;
        let (x_offset, width) = region.horizontal_range();
        let base = (region.origin.1 - work.aggregate.origin.1) * width + x_offset;
        let mut params = [
            origin.0,
            origin.1,
            size.0,
            size.1,
            x_offset,
            width,
            level_row,
            gamut_row,
            rows,
            work.record_base,
            base,
            0,
            u32::from(metrics_only),
            0,
            0,
            0,
        ];
        // SAFETY: single-mip FP16 texture, aligned uint4 cbuffer and disjoint
        // shader bindings. Unbind before copying or reusing the render target.
        unsafe {
            let src = created(|out| {
                self.device
                    .CreateShaderResourceView(texture, None, Some(out))
            })?;
            c.UpdateSubresource(&p.constants, 0, None, params.as_ptr().cast(), 0, 0);
            if work.first {
                c.ClearUnorderedAccessViewUint(&p.output, &[0; 4]);
            }
            c.CSSetShader(&p.shader, None);
            c.CSSetConstantBuffers(0, Some(&[Some(p.constants.clone())]));
            c.CSSetShaderResources(0, Some(&[Some(src), Some(p.lut.clone())]));
            c.CSSetUnorderedAccessViews(0, 1, Some(&Some(p.output.clone())), None);
            if histogram {
                c.Dispatch(groups, 1, 1);
                // The second dispatch reads only the scratch rows written by
                // the first dispatch. A single group reduces 256 prior groups.
                params[11] = groups;
                c.UpdateSubresource(&p.constants, 0, None, params.as_ptr().cast(), 0, 0);
                c.Dispatch(groups.div_ceil(GROUP), 1, 1);
            }
            if let Some(density) = density {
                c.CSSetShader(&density.shader, None);
                c.CSSetShaderResources(1, Some(&[Some(density.lut.clone())]));
                c.Dispatch(groups, 1, 1);
            }
            c.CSSetShaderResources(0, Some(&[None, None]));
            c.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
            c.CSSetConstantBuffers(0, Some(&[None]));
            c.CSSetShader(None, None);
            let area = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: ROW,
                bottom: rows,
                back: 1,
            };
            if work.last {
                c.CopySubresourceRegion(p.staging.as_ref(), 0, 0, 0, 0, &p.dest, 0, Some(&area));
            }
        }
        Ok(Readback {
            data: p.staging.clone(),
            records,
            metrics_only,
            #[cfg(test)]
            rows,
            gamut,
        })
    }
}

impl Readback {
    pub(super) fn poll(&self, r: &Renderer, request: &Pending) -> WinResult<Option<Frame>> {
        let mapped = match MappedSubresource::read(
            &r.context,
            &self.data,
            D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
        ) {
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
            result => result?,
        };
        let mut stats = Statistics::new(request.white);
        stats.metrics_only = self.metrics_only;
        // SAFETY: descriptor() and the copied rectangle initialize the header
        // and ceil(records/256) complete rows of R32_UINT, excluding padding.
        let head = unsafe { mapped.row::<u32>(0, 828) };
        stats
            .channels
            .as_flattened_mut()
            .copy_from_slice(&head[..768]);
        stats.count = head[768];
        stats.highlights.copy_from_slice(&head[769..773]);
        let mut first = u32::MAX;
        for start in (0..self.records).step_by(256) {
            let n = (self.records - start).min(256) as usize;
            let row = unsafe { mapped.row::<u32>((start / 256 + 1) as usize, n * 4) };
            for group in row.as_chunks::<4>().0 {
                stats.sum +=
                    f64::from(f32::from_bits(group[0])) + f64::from(f32::from_bits(group[3]));
                let value = f32::from_bits(group[1]);
                if value > stats.peak || (value == stats.peak && group[2] < first) {
                    stats.peak = value;
                    first = group[2];
                }
            }
        }
        if first != u32::MAX {
            stats.peak_index = first;
        }
        let mut first = 1 + self.records.div_ceil(ROW / 4);
        if self.records != 0 {
            let n = if self.metrics_only {
                METRIC_ROWS
            } else {
                LEVEL_ROWS
            };
            for row in stats
                .levels
                .0
                .as_chunks_mut::<{ ROW as usize }>()
                .0
                .iter_mut()
                .take(n as usize)
            {
                row.copy_from_slice(unsafe { mapped.row::<u32>(first as usize, ROW as usize) });
                first += 1;
            }
        }
        let gamut = self.gamut.then(|| {
            let mut data = Vec::with_capacity((GAMUT_ROWS * ROW) as usize);
            for y in first..first + GAMUT_ROWS {
                data.extend_from_slice(unsafe { mapped.row::<u32>(y as usize, ROW as usize) });
            }
            (head[800..828].try_into().unwrap(), data)
        });
        Ok(Some(Frame {
            pixels: Vec::new(),
            region: request.region,
            white: request.white,
            gpu: Some(Box::new(Summary { stats, gamut })),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(r: &Renderer, p: Pending) -> Frame {
        let start = Instant::now();
        loop {
            if let Some(f) = r.poll_analysis(&p).unwrap() {
                return f;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn group_covers_whole_scanlines_and_bounds_work_between_cancellation_checks() {
        for (size, expected) in [
            ((4000, 3000), 3),
            ((12000, 8000), 23),
            ((20003, 512), 4),
            ((20003, 12000), MAX_TILES),
        ] {
            let region = Region::visible(size, [1., 1., 0., 0.], size, 1);
            let plan = plan(region.tile(0, 0).unwrap(), true, Reduction::WithGamut);
            assert_eq!(plan.len(), expected);
            let area = plan[0].aggregate;
            assert_eq!(area.size.0, size.0);
            assert_eq!(area.size.1.min(size.1), area.size.1);
            let mut pixels = 0;
            let mut base = 0;
            for (i, work) in plan.iter().enumerate() {
                assert_eq!(work.first, i == 0);
                assert_eq!(work.last, i + 1 == expected);
                assert_eq!(work.record_base, base);
                let n = work.tile.size.0 * work.tile.size.1;
                assert!(n <= BAND_PIXELS);
                pixels += n;
                base += n.div_ceil(GROUP * GROUP);
            }
            assert_eq!(base, plan[0].records);
            assert_eq!(pixels, area.size.0 * area.size.1);
            if expected < MAX_TILES {
                assert_eq!(area.size, size);
            }
        }
    }

    fn source(r: &Renderer, reduction: Reduction) -> (Box<Snapshot>, u64, usize) {
        let mut partial = None;
        let mut bytes = 0;
        let mut submits = 0;
        loop {
            let pending = r
                .capture_analyzed(1., None, true, reduction, partial.as_deref())
                .unwrap();
            submits += 1;
            bytes += if let Some(gpu) = &pending.gpu {
                u64::from(gpu.rows) * 4096
            } else {
                u64::from(pending.region.size.0 * pending.region.size.1) * 8
            };
            let frame = wait(r, pending);
            match frame
                .advance_scope(
                    partial.take(),
                    Default::default(),
                    false,
                    matches!(reduction, Reduction::WithGamut | Reduction::Cpu),
                    || false,
                )
                .unwrap()
            {
                Measurement::More(totals) => partial = Some(totals),
                Measurement::Complete(s) => return (s, bytes, submits),
                Measurement::Density(_) => panic!(),
            }
        }
    }

    #[test]
    fn gpu_last_tile_wins_and_dropped_requests_do_not_leak_counts() {
        // One complete band and a two-row tail. Cover the original-image
        // offset, pending staging ownership, and cancellation before publish.
        let (width, height) = (2048, 2050);
        let mut data = vec![0x3c00; (width * height * 4) as usize];
        let ix = data.len() - 4;
        data[ix..ix + 3].fill(0x5100);
        let mut r = Renderer::new(100, 100).unwrap();
        r.load(&Image {
            width,
            height,
            has_alpha: false,
            pixels: Pixels::Half(data, 0.),
        })
        .unwrap();
        let old = r
            .capture_analyzed(1., None, true, Reduction::Histogram, None)
            .unwrap();
        assert_eq!(old.region.size, (width, height));
        let (metrics, bytes, submits) = source(&r, Reduction::Metrics);
        assert_eq!(submits, 1);
        assert_eq!(bytes, 10 * 4096);
        assert!(metrics.histogram.is_empty() && metrics.waveform.is_empty());
        assert_eq!(metrics.count, width * height);
        assert_eq!(metrics.peak_pixel, [width - 1, height - 1]);
        assert_eq!(metrics.peak, 3200.);
        assert_eq!(metrics.highlights, [1; 4]);
        let reference = wait(&r, old).measure(Default::default(), || false).unwrap();
        assert_eq!(metrics.percentiles, reference.percentiles);
        assert_eq!(metrics.mean, reference.mean);
        let canceled = r
            .capture_analyzed(1., None, true, Reduction::Histogram, None)
            .unwrap();
        assert!(
            wait(&r, canceled)
                .advance_scope(None, Default::default(), false, false, || true)
                .is_none()
        );
        let request = r
            .capture_area(
                1.,
                None,
                true,
                Reduction::Histogram,
                None,
                Some([15, 10, 19, 12]),
            )
            .unwrap();
        let clean = wait(&r, request)
            .measure(Default::default(), || false)
            .unwrap();
        assert_eq!(clean.count, 8);
        assert_eq!(clean.peak_pixel, [15, 10]);
        assert_eq!(clean.peak, 80.);
        assert_eq!(clean.highlights, [0; 4]);
    }

    #[test]
    fn missing_gamut_compute_preserves_first_band_and_uses_cpu_for_density() {
        // Pretend the device supports FP32 histogram reduction but not the
        // optional doubles used by the CIE shader.
        let mut r = Renderer::new(1024, 512).unwrap();
        r.load(&Image {
            width: 1,
            height: 1,
            has_alpha: false,
            pixels: Pixels::Half(vec![0x3c00; 4], 0.),
        })
        .unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        let mut pipeline = Pipeline::new(&r.device, 700, r.controls.display.white).unwrap();
        pipeline.gamut = Some(Err(E_INVALIDARG.into()));
        *r.histogram.borrow_mut() = Some(pipeline);
        // Use the full canvas at a zoom which covers the entire width.
        let pending = r
            .capture_analyzed(2., None, false, Reduction::WithGamut, None)
            .unwrap();
        assert_eq!(pending.region.size, (1024, 512));
        assert!(!pending.reduced());
        let s = wait(&r, pending)
            .measure(Default::default(), || false)
            .unwrap();
        assert_eq!(s.count, 1024 * 512);
        assert_eq!(s.peak, 80.);
        assert_eq!(s.distribution.unwrap().counts(0).physical, 1024 * 512);
    }

    #[test]
    fn horizontal_tiles_preserve_waveform_and_scanline_peak_order() {
        let mut r = Renderer::new(800, 300).unwrap();
        let (width, height) = (20003, 9);
        let mut pixels = vec![0x3c00; (width * height * 4) as usize];
        for (x, y) in [(30, 4), (19003, 2)] {
            let position = ((y * width + x) * 4) as usize;
            pixels[position..position + 3].fill(0x5100);
        }
        r.load(&Image {
            width,
            height,
            has_alpha: false,
            pixels: Pixels::Half(pixels, 0.),
        })
        .unwrap();
        let (cpu, _, cpu_count) = source(&r, Reduction::Cpu);
        let (gpu, _, gpu_count) = source(&r, Reduction::Histogram);
        assert_eq!((cpu_count, gpu_count), (2, 1));
        assert_eq!(gpu.peak_pixel, [19003, 2]);
        assert_eq!(gpu.peak_pixel, cpu.peak_pixel);
        assert_eq!(gpu.highlights, [2; 4]);
        assert!(gpu.levels.0 == cpu.levels.0);
    }

    #[test]
    #[ignore = "12 MP synthetic source or optional HDR_VIEWER_HEIF_SAMPLES"]
    fn benchmark_gpu_source() {
        let mut r = Renderer::new(800, 600).unwrap();
        if let Some(path) = std::env::var_os("HDR_VIEWER_HEIF_SAMPLES") {
            let path = std::path::PathBuf::from(path).join("hlg-test.heic");
            r.load(&crate::decode::load(&path).unwrap()).unwrap();
        } else {
            let (width, height) = (4000, 3000);
            let mut data = Vec::with_capacity((width * height * 4) as usize);
            for i in 0..width * height {
                let k = i as u16;
                data.extend_from_slice(&[
                    0x3000 + k % 0x2100,
                    0x3800 + k.wrapping_mul(3) % 0x1000,
                    0x3c00 + k.wrapping_mul(5) % 0x1000,
                    0x3c00,
                ]);
            }
            r.load(&Image {
                width,
                height,
                has_alpha: false,
                pixels: Pixels::Half(data, 0.),
            })
            .unwrap();
        }
        let (cpu, cpu_bytes, cpu_submits) = source(&r, Reduction::Cpu);
        println!(
            "Original {:?} CPU bytes={cpu_bytes} submissions={cpu_submits}",
            r.image_size()
        );
        for (name, reduction) in [
            ("Histogram", Reduction::Histogram),
            ("WithGamut", Reduction::WithGamut),
            ("Metrics", Reduction::Metrics),
        ] {
            let mut times = Vec::new();
            let mut readback = 0;
            let mut rounds = 0;
            for i in 0..11 {
                let start = Instant::now();
                let (s, bytes, n) = source(&r, reduction);
                if i >= 2 {
                    times.push(start.elapsed().as_secs_f64() * 1000.);
                }
                readback = bytes;
                rounds = n;
                assert_eq!(cpu.count, s.count);
                assert_eq!(cpu.peak_pixel, s.peak_pixel);
                assert_eq!(cpu.peak, s.peak);
                assert!((cpu.mean - s.mean).abs() < 0.001);
                assert_eq!(cpu.percentiles, s.percentiles);
                assert_eq!(cpu.highlights, s.highlights);
                if !matches!(reduction, Reduction::Metrics) {
                    assert_eq!(cpu.channels, s.channels);
                    assert!(cpu.waveform == s.waveform);
                    assert!(cpu.levels.0 == s.levels.0);
                }
                if let Some(distribution) = s.distribution {
                    distribution.assert_same(cpu.distribution.as_ref().unwrap());
                }
            }
            times.sort_by(f64::total_cmp);
            println!(
                "Original {name} bytes={readback} submissions={rounds} median {:.3} ms",
                times[4]
            );
        }
    }

    #[test]
    fn gamut_parity_including_negative_channels_primaries_and_band_edges() {
        let (width, height) = (997, 561);
        let mut r = Renderer::new(width, height).unwrap();
        let mut data = Vec::new();
        let mut seed = 74u32;
        for i in 0..width * height {
            let rgb = match i % 19 {
                0 => [0x3c00, 0, 0],
                1 => [0, 0x3c00, 0],
                2 => [0, 0, 0x3c00],
                3 => [0; 3],
                4 => [0x3c00; 3],
                5 => [0x4100; 3],
                6 => [0x4500; 3],
                7 => [0x4a40; 3],
                8 => [0x4e40; 3],
                _ => std::array::from_fn(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    ((seed >> 16) as u16 & 0x8000) | ((seed % 0x5700) as u16)
                }),
            };
            data.extend_from_slice(&rgb);
            data.push(0x3c00);
        }
        r.load(&Image {
            width,
            height,
            has_alpha: false,
            pixels: Pixels::Half(data, 0.),
        })
        .unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        let reference = wait(&r, r.capture(1., None).unwrap())
            .measure(Default::default(), || false)
            .unwrap();
        let p = r
            .capture_analyzed(1., None, false, Reduction::WithGamut, None)
            .unwrap();
        if Gamut::new(&r.device).is_ok() {
            assert!(p.gpu.as_ref().is_some_and(|v| v.gamut));
        }
        let result = wait(&r, p).measure(Default::default(), || false).unwrap();
        assert_eq!(reference.channels, result.channels);
        assert_eq!(reference.highlights, result.highlights);
        assert_eq!(reference.percentiles, result.percentiles);
        assert!(reference.waveform == result.waveform);
        let extra = r
            .capture_analyzed(1., None, false, Reduction::GamutOnly, None)
            .unwrap();
        if let Some(gpu) = extra.gpu.as_ref() {
            assert_eq!(gpu.records, 0, "supplement must skip the histogram");
        }
        let Measurement::Density(density) = wait(&r, extra)
            .advance_scope(None, Default::default(), true, true, || false)
            .unwrap()
        else {
            panic!()
        };
        result.distribution.as_ref().unwrap().assert_same(&density);
        assert_eq!(reference.peak_pixel, result.peak_pixel);
        reference
            .distribution
            .unwrap()
            .assert_same(&result.distribution.unwrap());
    }

    #[test]
    fn histogram_matches_cpu_with_offsets_partial_groups_and_outstanding_requests() {
        let mut r = Renderer::new(614, 389).unwrap();
        let mut data = Vec::new();
        for i in 0..(331 * 239) {
            let red = (i * 179 % 0x5000) as u16;
            data.extend_from_slice(&[red, 0x4000 + (i % 0x1000) as u16, 0xbc00, 0x3c00]);
        }
        r.load(&Image {
            width: 331,
            height: 239,
            has_alpha: false,
            pixels: Pixels::Half(data, 0.),
        })
        .unwrap();
        r.controls.prefs.mode = crate::settings::Mode::Alternate;
        for (full, zoom, white) in [(false, 0.71, 1.), (false, 1.7, 2.5), (true, 1., 1.)] {
            r.controls.display.white = white;
            let first = r
                .capture_analyzed(zoom, None, full, Reduction::Histogram, None)
                .unwrap();
            assert!(first.gpu.is_some());
            let other = r
                .capture_analyzed(1.2, None, false, Reduction::Histogram, None)
                .unwrap();
            let reference = wait(
                &r,
                r.capture_analyzed(zoom, None, full, Reduction::Cpu, None)
                    .unwrap(),
            );
            let actual = wait(&r, first).gpu.unwrap().stats;
            let mut cpu = Accumulator::new(reference.white, false, false);
            cpu.scan(&reference.pixels, reference.region, 0, &|| false)
                .unwrap();
            let expected = cpu.stats.unwrap();
            assert_eq!(actual.count, expected.count);
            assert!(actual.levels.0 == expected.levels.0);
            assert_eq!(actual.highlights, expected.highlights);
            assert_eq!(actual.channels, expected.channels);
            assert_eq!(actual.peak, expected.peak);
            assert_eq!(actual.peak_index, expected.peak_index);
            assert!((actual.sum - expected.sum).abs() <= expected.sum * 0.000001);
            assert!(wait(&r, other).gpu.is_some());
        }
    }

    #[test]
    #[ignore = "requires HDR_VIEWER_HEIF_SAMPLES and a 4K offscreen surface"]
    fn benchmark_histogram_4k() {
        let path = std::path::PathBuf::from(std::env::var_os("HDR_VIEWER_HEIF_SAMPLES").unwrap())
            .join("hlg-test.heic");
        let mut r = Renderer::new(3840, 2160).unwrap();
        r.load(&crate::decode::load(&path).unwrap()).unwrap();
        let mut measurements = [Vec::new(), Vec::new(), Vec::new()];
        let mut bytes = [0u64; 3];
        for round in 0..11 {
            let mut reference: Option<Box<Snapshot>> = None;
            for idx in [0, 1, 2] {
                let fast = idx == 1;
                let start = Instant::now();
                let mut partial = None;
                bytes[idx] = 0;
                loop {
                    let p = if idx == 0 {
                        r.capture_rows(
                            1.5,
                            None,
                            false,
                            partial.as_deref().map_or(0, |a: &Accumulator| a.rows),
                            BAND_PIXELS,
                        )
                        .unwrap()
                    } else {
                        r.capture_analyzed(
                            1.5,
                            None,
                            false,
                            if fast {
                                Reduction::Histogram
                            } else {
                                Reduction::WithGamut
                            },
                            partial.as_deref(),
                        )
                        .unwrap()
                    };
                    if let Some(gpu) = &p.gpu {
                        bytes[idx] += u64::from(gpu.rows) * 4096;
                    } else {
                        bytes[idx] += u64::from(p.region.size.0 * p.region.size.1) * 8;
                    }
                    let f = wait(&r, p);
                    match f
                        .advance_scope(partial.take(), Default::default(), false, !fast, || false)
                        .unwrap()
                    {
                        Measurement::More(n) => partial = Some(n),
                        Measurement::Complete(s) => {
                            let elapsed = start.elapsed().as_secs_f64() * 1000.;
                            if round >= 2 {
                                measurements[idx].push(elapsed);
                            }
                            assert_eq!(s.count, 3840 * 2160);
                            if let Some(a) = reference.as_ref() {
                                assert_eq!(s.peak, a.peak);
                                assert_eq!(s.peak_pixel, a.peak_pixel);
                                assert_eq!(s.highlights, a.highlights);
                                assert_eq!(s.percentiles, a.percentiles);
                                assert!(s.waveform == a.waveform);
                                assert!(s.levels.0 == a.levels.0);
                                assert!((s.mean - a.mean).abs() < 0.001);
                                assert_eq!(s.channels, a.channels);
                                if let Some(d) = s.distribution {
                                    d.assert_same(a.distribution.as_ref().unwrap());
                                }
                            } else {
                                reference = Some(s);
                            }
                            break;
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
        for (i, set) in measurements.iter_mut().enumerate() {
            set.sort_by(f64::total_cmp);
            println!(
                "4K {} bytes={} median {:.3} ms",
                ["CPU + gamut", "GPU histogram", "GPU + gamut"][i],
                bytes[i],
                set[4]
            );
        }
    }
}
