//! Probe only the visible image. MediaPlayer callbacks may outlive a
//! navigation or another play of the same file, so tag each session.
use super::*;
use crate::motion::{Clip, find_with_cloud_policy};
use std::sync::atomic::{AtomicBool, Ordering};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlaybackState, MediaPlayer, MediaPlayerError, MediaPlayerFailedEventArgs},
    },
    core::{IInspectable, Result as WinResult},
};

pub enum Update {
    Found(Option<Box<Clip>>),
    Prepared(Result<Box<(Clip, MediaSource)>, String>),
    Frame,
    Finished,
    Failed(String),
    Mute(bool),
}

#[derive(Default)]
pub(super) struct Live {
    generation: u64,
    pub(super) clip: Option<Clip>,
    job: Option<ComponentTask>,
    player: Option<Playback>,
    sound: bool,
}

struct Playback {
    player: MediaPlayer,
    source: MediaSource,
    pending: Arc<AtomicBool>,
    frame: Option<i64>,
    ended: Option<i64>,
    failed: Option<i64>,
}

fn format_media_error(
    error: Option<MediaPlayerError>,
    extended: Option<windows::core::HRESULT>,
    message: Option<&str>,
) -> String {
    let kind = match error {
        Some(MediaPlayerError::Aborted) => "Aborted",
        Some(MediaPlayerError::NetworkError) => "NetworkError",
        Some(MediaPlayerError::DecodingError) => "DecodingError",
        Some(MediaPlayerError::SourceNotSupported) => "SourceNotSupported",
        Some(MediaPlayerError::Unknown) | Some(_) => "Unknown",
        None => "",
    };
    let msg = message.map(str::trim).unwrap_or_default();
    let code = extended
        .filter(|hr| hr.is_err())
        .map(|hr| format!("0x{:08X}", hr.0 as u32));
    match (kind.is_empty(), msg.is_empty(), code) {
        (false, false, Some(code)) => format!("{kind} ({code}): {msg}"),
        (false, false, None) => format!("{kind}: {msg}"),
        (false, true, Some(code)) => format!("{kind} ({code})"),
        (false, true, None) => kind.into(),
        (true, false, Some(code)) => format!("{code}: {msg}"),
        (true, false, None) => msg.into(),
        (true, true, Some(code)) => code,
        (true, true, None) => "Unknown".into(),
    }
}

fn playback_state_label(state: MediaPlaybackState) -> &'static str {
    match state {
        MediaPlaybackState::Opening => "Opening",
        MediaPlaybackState::Buffering => "Buffering",
        MediaPlaybackState::Playing => "Playing",
        MediaPlaybackState::Paused => "Paused",
        _ => "None",
    }
}

impl Playback {
    fn start(
        source: MediaSource,
        muted: bool,
        generation: u64,
        ctx: &ComponentContext<Viewer>,
    ) -> WinResult<Self> {
        // Establish the cleanup guard before setting properties or hooking
        // events. A partially registered player also owns the media source.
        let mut session = Self {
            player: MediaPlayer::new().inspect_err(|_| {
                _ = source.Close();
            })?,
            source,
            pending: Arc::default(),
            frame: None,
            ended: None,
            failed: None,
        };
        let player = &session.player;
        player.SetAutoPlay(false)?;
        player.SetIsMuted(muted)?;
        player.SetIsVideoFrameServerEnabled(true)?;
        let flag = session.pending.clone();
        let sink = ctx.completion();
        session.frame = Some(player.VideoFrameAvailable(&TypedEventHandler::<
            MediaPlayer,
            IInspectable,
        >::new(move |_, _| {
            if !flag.swap(true, Ordering::Relaxed)
                && !sink
                    .clone()
                    .complete(Message::Live(generation, Update::Frame))
            {
                flag.store(false, Ordering::Relaxed);
            }
            Ok(())
        }))?);
        let sink = ctx.completion();
        session.ended = Some(player.MediaEnded(
            &TypedEventHandler::<MediaPlayer, IInspectable>::new(move |_, _| {
                _ = sink
                    .clone()
                    .complete(Message::Live(generation, Update::Finished));
                Ok(())
            }),
        )?);
        let sink = ctx.completion();
        session.failed = Some(player.MediaFailed(&TypedEventHandler::<
            MediaPlayer,
            MediaPlayerFailedEventArgs,
        >::new(move |_, args| {
            let detail = match args.as_ref() {
                Some(a) => {
                    let error = a.Error().ok();
                    let extended = a.ExtendedErrorCode().ok();
                    let message = a.ErrorMessage().ok().map(|s| s.to_string_lossy());
                    format_media_error(error, extended, message.as_deref())
                }
                None => "Unknown".into(),
            };
            _ = sink
                .clone()
                .complete(Message::Live(generation, Update::Failed(detail)));
            Ok(())
        }))?);
        session.player.SetSource(&session.source)?;
        session.player.Play()?;
        Ok(session)
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        if let Some(token) = self.frame {
            _ = self.player.RemoveVideoFrameAvailable(token);
        }
        if let Some(token) = self.ended {
            _ = self.player.RemoveMediaEnded(token);
        }
        if let Some(token) = self.failed {
            _ = self.player.RemoveMediaFailed(token);
        }
        _ = self.player.Pause();
        _ = self.player.Close();
        _ = self.source.Close();
    }
}

impl Live {
    pub(super) fn active(&self) -> bool {
        self.player.is_some() || self.job.is_some() && self.clip.is_some()
    }
    fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(job) = self.job.take() {
            job.cancel();
        }
        self.player = None;
    }
    pub(super) fn reset(&mut self) {
        self.cancel();
        self.clip = None;
        self.sound = false;
    }
    pub(super) fn playback_diagnostics(&self) -> Option<String> {
        let clip = self.clip.as_ref()?;
        let muted = if self.sound { "off" } else { "on" };
        let mut parts = vec![format!("muted {muted}")];
        if let Some(session) = self
            .player
            .as_ref()
            .and_then(|p| p.player.PlaybackSession().ok())
        {
            if let Ok(state) = session.PlaybackState() {
                parts.push(format!("playback {}", playback_state_label(state)));
            }
            if let Ok(duration) = session.NaturalDuration()
                && duration.duration > 0
            {
                let secs = duration.duration as f64 / 10_000_000.0;
                parts.push(format!("{secs:.2}s"));
            }
            if let (Ok(w), Ok(h)) = (session.NaturalVideoWidth(), session.NaturalVideoHeight())
                && w > 0
                && h > 0
            {
                parts.push(format!("{w}x{h}"));
            }
        } else if self.active() {
            parts.push("playback Opening".into());
        } else {
            parts.push("playback Idle".into());
        }
        parts.push(clip.kind.into());
        Some(parts.join("; "))
    }

    pub(super) fn probe(
        &mut self,
        ctx: &ComponentContext<Viewer>,
        key: Key,
        kind: crate::decode::Container,
        skip_cloud: bool,
    ) {
        let generation = self.generation;
        self.job = Some(ctx.spawn_background(move |cancel| {
            let clip = find_with_cloud_policy(&key, kind, skip_cloud, || cancel.is_cancelled());
            Message::Live(generation, Update::Found(clip.map(Box::new)))
        }));
    }
}

// Keep one vector image per ink color. WinUI can reuse the same SVG source
// across frames without laying out a separate XAML element for every dot.
fn live_icon(light: bool) -> Image {
    use std::{fmt::Write, sync::LazyLock};
    static ICONS: LazyLock<[EncodedImage; 2]> = LazyLock::new(|| {
        ["white", "black"].map(|ink| {
            let mut svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 18 18" fill="{ink}">
                <circle cx="9" cy="9" r="1.5"/>
                <circle cx="9" cy="9" r="3.4" stroke="{ink}" stroke-width="1.2" stroke-opacity=".706" fill="none"/>
                <g fill-opacity=".902">"#
            );
            for n in 0..16 {
                let (dy, dx) = (std::f64::consts::TAU * n as f64 / 16.).sin_cos();
                write!(svg, r#"<circle cx="{:.4}" cy="{:.4}" r=".75"/>"#,
                    9. + 7.5 * dx, 9. + 7.5 * dy).unwrap();
            }
            svg.push_str("</g></svg>");
            EncodedImage::new(svg.into_bytes())
        })
    });
    Image::new()
        .source_svg(ICONS[usize::from(light)].clone())
        .width(18.)
        .height(18.)
        .vertical_alignment(VerticalAlignment::Center)
}

impl Viewer {
    pub(super) fn stop_live(&mut self) -> Result<(), String> {
        if self.live.active() {
            self.live.cancel();
        }
        if self.renderer.as_mut().is_some_and(Renderer::stop_video) {
            self.draw()?;
        }
        Ok(())
    }

    pub(super) fn toggle_live(&mut self, ctx: &ComponentContext<Self>) -> Result<(), String> {
        if self.live.active() {
            return self.stop_live();
        }
        if self.loading || self.file_actions.modal() {
            return Ok(());
        }
        let Some(clip) = self.live.clip.clone() else {
            return Ok(());
        };
        self.error = None;
        self.live.cancel();
        let generation = self.live.generation;
        self.live.job = Some(ctx.spawn_background(move |cancel| {
            Message::Live(
                generation,
                Update::Prepared(
                    clip.open_cancellable(|| cancel.is_cancelled())
                        .map(Box::new),
                ),
            )
        }));
        _ = self.canvas.request_focus();
        Ok(())
    }

    pub(super) fn update_live(
        &mut self,
        ctx: &ComponentContext<Self>,
        generation: u64,
        update: Update,
    ) -> Result<(), String> {
        if self.live.generation != generation {
            return Ok(());
        }
        match update {
            Update::Found(clip) => {
                self.live.job = None;
                self.live.clip = clip.map(|v| *v);
            }
            Update::Prepared(result) => {
                self.live.job = None;
                let (clip, source) =
                    *result.map_err(|s| tr!(StatusLivePhotoVideoUnavailable, s))?;
                self.live.clip = Some(clip);
                self.live.player = Some(
                    Playback::start(source, !self.live.sound, generation, ctx)
                        .map_err(|e| tr!(PlaybackError, e))?,
                );
            }
            Update::Mute(muted) => {
                if let Some(session) = &self.live.player {
                    session
                        .player
                        .SetIsMuted(muted)
                        .map_err(|e| e.to_string())?;
                }
                self.live.sound = !muted;
            }
            Update::Frame => {
                if let (Some(session), Some(r)) = (&self.live.player, &mut self.renderer) {
                    session.pending.store(false, Ordering::Relaxed);
                    let prefer_float = self
                        .live
                        .clip
                        .as_ref()
                        .and_then(|clip| clip.video.as_ref())
                        .is_some_and(|video| video.prefer_float());
                    match r.update_video(&session.player, prefer_float) {
                        Ok(false) => {}
                        Ok(true) => {
                            // Present without scheduling still-image analysis on every video frame.
                            let zoom = self.zoom();
                            self.renderer.as_mut().unwrap().draw(zoom)?;
                            self.last_draw = Some(std::time::Instant::now());
                        }
                        Err(e) => {
                            self.stop_live()?;
                            return Err(tr!(PlaybackError, e));
                        }
                    }
                }
            }
            Update::Finished => self.stop_live()?,
            Update::Failed(detail) => {
                self.stop_live()?;
                return Err(tr!(PlaybackError, detail));
            }
        }
        Ok(())
    }

    pub(super) fn live_overlay(&self, ctx: &ViewContext<Self>) -> Option<View> {
        let clip = self.live.clip.as_ref()?;
        let label = if self.live.player.is_some() {
            tr!(LivePhotoStop)
        } else if self.live.active() {
            tr!(CancelPhoto)
        } else {
            tr!(LivePhotoPlay)
        };
        let play = Button::new()
            .style(ButtonStyle::Subtle)
            .height(32.)
            .padding(Thickness::xy(8., 0.))
            .automation_id("LivePhotoButton")
            .automation_name(label)
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(7.)
                    .children((
                        live_icon(self.light()),
                        TextBlock::new()
                            .text(tr!(InspectorLabelLive_Text))
                            .font_size(13.)
                            .vertical_alignment(VerticalAlignment::Center),
                    )),
            )
            .on_click(ctx.callback(|()| Message::Action(Action::PlayMotion)))
            .tooltip(format!("{label} ({})\n{}", tr!(SpaceKey), clip.summary()));
        let generation = self.live.generation;
        let muted = !self.live.sound;
        let mute_label = if muted {
            tr!(UnmutePhoto)
        } else {
            tr!(LivePhotoMute)
        };
        let mute = ToggleButton::new()
            .width(32.)
            .height(32.)
            .automation_id("LivePhotoMuteToggle")
            .automation_name(mute_label)
            .content(
                FontIcon::new()
                    .margin(Thickness::xy(-8., 0.))
                    .font_size(14.)
                    .glyph(if muted { "\u{e74f}" } else { "\u{e767}" }),
            )
            .is_checked(muted)
            .on_is_checked_changed(ctx.callback(move |v: Option<bool>| {
                Message::Live(generation, Update::Mute(v.unwrap_or(true)))
            }))
            .tooltip(mute_label);
        Some(
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(16.)
                .padding(4.)
                .corner_radius(4.)
                .background(self.panel_color())
                .border_brush(self.ink(32))
                .border_thickness(1.)
                .content(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(3.)
                        .children((
                            play,
                            Border::new()
                                .width(1.)
                                .height(18.)
                                .vertical_alignment(VerticalAlignment::Center)
                                .background(self.ink(48)),
                            mute,
                        )),
                )
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_failed_formats_error_enum_hresult_and_message() {
        assert_eq!(
            format_media_error(
                Some(MediaPlayerError::DecodingError),
                Some(windows::core::HRESULT(0xC00D36C4_u32 as i32)),
                Some("")
            ),
            "DecodingError (0xC00D36C4)"
        );
        assert_eq!(
            format_media_error(
                Some(MediaPlayerError::SourceNotSupported),
                Some(windows::core::HRESULT(0)),
                Some("Unsupported codec")
            ),
            "SourceNotSupported: Unsupported codec"
        );
        assert_eq!(format_media_error(None, None, None), "Unknown");
    }
}
