//! A neighbour can be evicted at any time. Keep speculative uploads small
//! relative to both the adapter's current local budget and free system RAM.
use super::*;
use crate::cache::BUDGET;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const MIB: u64 = 1024 * 1024;

fn target(estimate: u64, cached: u64, available: Option<u64>, local: Option<(u64, u64)>) -> u64 {
    // Keep the 256 MiB fallback on drivers without DXGI budget information.
    let desired = estimate.clamp(BUDGET, 768 * MIB);
    let ram = available.map_or(BUDGET, |free| free.saturating_sub(512 * MIB) / 8);
    let gpu = local.map_or(BUDGET, |(budget, usage)| {
        // Discount only our own reclaimable surfaces, otherwise the cache
        // would continuously expand and shrink in response to its own usage.
        let headroom = budget.saturating_sub(usage.saturating_sub(cached));
        (headroom / 4).min(budget / 6)
    });
    let bytes = desired.min(ram).min(gpu);
    if bytes < 16 * MIB { 0 } else { bytes }
}

impl Renderer {
    /// Run the driver and system calls on the existing folder worker. Only
    /// the free-threaded device leaves the UI thread, never its context.
    pub fn budget_query(
        &self,
        cache: &crate::cache::Cache,
        radius: usize,
        direction: i32,
    ) -> impl FnOnce() -> u64 + Send + 'static + use<> {
        let device = self.device.clone();
        let cached = cache.used();
        let source = self.texture.as_ref().map_or(0, |t| t.bytes);
        let estimate = cache.working_set(source, radius, direction);
        move || {
            let mut memory = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            // SAFETY: query buffers are fully sized and live through the calls.
            let available = unsafe { GlobalMemoryStatusEx(&mut memory) }
                .ok()
                .map(|()| memory.ullAvailPhys.min(memory.ullAvailPageFile));
            let local = (|| unsafe {
                let adapter = device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?;
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                adapter
                    .cast::<IDXGIAdapter3>()
                    .ok()?
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                    .ok()?;
                (info.Budget > 0).then_some((info.Budget, info.CurrentUsage))
            })();
            target(estimate, cached, available, local)
        }
    }
}

#[test]
fn neighbour_budget_can_be_queried_off_the_render_thread() -> Result<(), String> {
    let renderer = Renderer::new(32, 32)?;
    let query = renderer.budget_query(&crate::cache::Cache::default(), 5, 1);
    let budget = std::thread::spawn(query).join().unwrap();
    assert!(budget <= BUDGET);
    assert!(budget == 0 || budget >= 16 * MIB);
    Ok(())
}

#[test]
fn neighbour_budget_tracks_pressure_and_caps_large_images() {
    let roomy = Some((12_288 * MIB, 2048 * MIB));
    let free = Some(16_384 * MIB);
    assert_eq!(target(0, 0, free, roomy), BUDGET);
    assert_eq!(target(600 * MIB, 0, free, roomy), 600 * MIB);
    assert_eq!(target(u64::MAX, 0, free, roomy), 768 * MIB);
    assert_eq!(target(u64::MAX, 0, free, None), BUDGET);
    assert_eq!(target(0, 0, Some(1024 * MIB), roomy), 64 * MIB);
    assert_eq!(target(0, 0, Some(400 * MIB), roomy), 0);
    assert_eq!(target(0, 0, free, Some((400 * MIB, 500 * MIB))), 0);
    let crowded = |used| Some((4096 * MIB, used * MIB));
    assert_eq!(target(0, 0, free, crowded(3584)), 128 * MIB);
    assert_eq!(target(0, 128 * MIB, free, crowded(3712)), 128 * MIB);
}
