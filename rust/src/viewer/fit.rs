//! Keep cached fit frames interactive. Restore the source on the loader,
//! independent of neighbour prefetch, and preserve the latest zoom and pan.
use super::*;

pub(super) const PREFETCH_IDLE: std::time::Duration = std::time::Duration::from_millis(600);

#[derive(Default)]
pub(super) struct Restore {
    generation: u64,
    pub task: Option<ComponentTask>,
    pub pending: Option<Action>,
    failed: bool,
}

impl Restore {
    pub fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending = None;
        self.failed = false;
    }
}

impl Viewer {
    pub(super) fn prefetch_quiet(&self) -> bool {
        !self.loading
            && self.worker.is_none()
            && self.neighbours.is_none()
            && self.settle_jump.is_none()
            && self.restore.task.is_none()
            && self.restore.pending.is_none()
            && self.can_cache_current()
            // The upload timer starts before the initial draw. Allow time
            // for that presentation, but avoid a trim during navigation.
            && self.last_draw.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500))
    }

    pub(super) fn analysis_visible(&self) -> bool {
        // Keep the chart and its texture alive until the panel finishes leaving.
        self.current.is_some() && self.inspector_mounted() && self.tab != 0 && !self.loading
    }

    pub(super) fn can_cache_current(&self) -> bool {
        self.page == Page::Image
            && !self.comparing()
            && self.magnification == Zoom::Fit
            && self.zoom_motion.is_none()
            && self.crop.is_none()
            && !self.analysis_visible()
            && !self.tools.heatmap
            && self.tools.split.is_none()
            && !self.file_actions.busy()
            && !self.file_actions.modal()
            && !self.live.active()
    }

    pub(super) fn defer_until_restored(&mut self, action: Action) -> bool {
        if self.page != Page::Image
            || self.loading
            || (matches!(action, Action::PlayMotion) && self.live.clip.is_none())
            || (matches!(action, Action::Crop) && self.chrome.fullscreen())
            || !self.renderer.as_ref().is_some_and(Renderer::has_fit_frame)
        {
            return false;
        }
        if self.restore.pending.is_none() && !self.file_actions.busy() && !self.file_actions.modal()
        {
            self.restore.pending = Some(action);
            self.restore.failed = false;
        }
        true
    }

    pub(super) fn sync_fit(&mut self, ctx: &ComponentContext<Self>) {
        let (Some(renderer), Some(key)) = (&self.renderer, &self.current) else {
            return;
        };
        if self.page != Page::Image || self.loading || self.restore.task.is_some() {
            return;
        }
        if renderer.can_cache_active() && self.idle.is_none() && self.can_cache_current() {
            self.idle =
                Some(ctx.set_timeout(std::time::Duration::from_secs(2), Message::ReleaseScratch));
        }
        if !renderer.has_fit_frame() {
            return;
        }
        if self.restore.failed {
            // A subsequent zoom gesture may have cleared the original error.
            // Keep an explicit warning while only a stale frame is available.
            self.error.get_or_insert_with(|| tr!(FileChanged).into());
            return;
        }
        // Both retained views are exact. Reading the file again at centred
        // 100% costs a full decode and can fail if another app has it locked.
        // Pan, resize, pixel analysis and export still request the original.
        if self.restore.pending.is_none()
            && !self.analysis_visible()
            && self.crop.is_none()
            && renderer.fit_exact(self.zoom())
        {
            return;
        }
        let id = self.restore.generation;
        let device = renderer.uploader();
        let key = key.clone();
        self.error = None;
        self.restore.task = Some(ctx.spawn_background(move |cancel| {
            let result = key.restore(&device, || cancel.is_cancelled());
            Message::Restored(id, key, result)
        }));
    }

    pub(super) fn finish_restore(
        &mut self,
        ctx: &ComponentContext<Self>,
        id: u64,
        key: Key,
        result: Result<Box<Prepared>, String>,
    ) -> Result<(), String> {
        if id != self.restore.generation
            || self.current.as_ref() != Some(&key)
            || self.restore.task.take().is_none()
        {
            return Ok(());
        }
        let action = self.restore.pending.take();
        // If the source disappeared or changed, leave the last known frame on
        // screen. Never loop on IO errors or execute a command on another file.
        self.restore.failed = true;
        let renderer = self
            .renderer
            .as_mut()
            .ok_or(tr!(ExceptionImageDisplayAreaNotReady))?;
        renderer.restore_source(*result?)?;
        self.restore.failed = false;
        self.idle =
            Some(ctx.set_timeout(std::time::Duration::from_secs(2), Message::ReleaseScratch));
        self.draw()?;
        if let Some(a) = action
            && !self.file_actions.modal()
            && !self.file_actions.busy()
        {
            self.handle(Message::Action(a), ctx)?;
        }
        Ok(())
    }
}

#[test]
fn early_reclaim_requires_a_quiet_fit_view() {
    let mut viewer = Viewer::default();
    assert!(viewer.prefetch_quiet());
    viewer.last_draw = Some(std::time::Instant::now());
    assert!(!viewer.prefetch_quiet());
    viewer.last_draw = Some(std::time::Instant::now() - PREFETCH_IDLE);
    assert!(viewer.prefetch_quiet());
    viewer.loading = true;
    assert!(!viewer.prefetch_quiet());
    viewer.loading = false;
    viewer.restore.pending = Some(Action::Crop);
    assert!(!viewer.prefetch_quiet());
    viewer.restore.pending = None;
    viewer.magnification = Zoom::Pixels(1.);
    assert!(!viewer.prefetch_quiet());
    viewer.magnification = Zoom::Fit;
    viewer.page = Page::Settings;
    assert!(!viewer.prefetch_quiet());
    viewer.page = Page::Image;
    viewer.tools.heatmap = true;
    assert!(!viewer.prefetch_quiet());
}
