//! Single-slot lookahead. Only CPU pixels cross this boundary. The batch
//! thread owns the D3D context and never holds two source textures at once.
use super::super::queue::available_memory;
use crate::{
    cache::{Decoded, Key},
    decode::{Scratch, wic_worker},
    files,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

const MIB: u64 = 1 << 20;

fn budget(free: u64) -> u64 {
    // Leave 1 GiB untouched, allow at most 1/24 of the rest for the image,
    // and leave room for native codec temporaries and interactive navigation.
    let bytes = (free.saturating_sub(1024 * MIB) / 24).min(128 * MIB);
    if bytes < 32 * MIB { 0 } else { bytes }
}

struct Request {
    path: PathBuf,
    scratch: Scratch,
}

pub(super) struct Staged {
    pub key: Key,
    pub pixels: Decoded,
    pub limit: u64,
}
type Reply = Result<Option<Staged>, String>;

fn decode(request: Request, limit: u64, canceled: &(dyn Fn() -> bool + Sync)) -> Reply {
    // Never hydrate online-only data speculatively. If the user explicitly
    // allowed it, the normal path will open it once it becomes the current job.
    // Even querying file attributes may block on an unavailable NAS. Check
    // the volume first, before doing any I/O through a network path.
    if limit == 0
        || canceled()
        || !Key::fixed_drive(&request.path)
        || !files::can_read_background(&request.path)
    {
        return Ok(None);
    }
    let key = Key::read(request.path)?;
    if key.length > (limit / 2).min(48 * MIB) || canceled() {
        return Ok(None);
    }
    if !files::can_read_background(&key.path) {
        return Ok(None);
    }
    let pixels = key.decode(&request.scratch, Some(limit), canceled)?;
    Ok(Some(Staged { key, pixels, limit }))
}

pub(super) struct Decoder {
    requests: SyncSender<Request>,
    replies: Receiver<Reply>,
    pending: bool,
}

impl Decoder {
    pub fn spawn<'s>(
        scope: &'s thread::Scope<'s, '_>,
        canceled: &'s (dyn Fn() -> bool + Sync),
    ) -> Option<Self> {
        if thread::available_parallelism().map_or(1, usize::from) < 4
            || budget(available_memory()) == 0
        {
            return None;
        }
        let (requests, rx) = mpsc::sync_channel(1);
        let (tx, replies) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("batch-next-image".into())
            .spawn_scoped(scope, move || {
                use windows::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                };
                // SAFETY: only this dedicated worker is reprioritized, never the
                // viewer, the process or a thread borrowed from a shared pool.
                let _ =
                    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
                let _wic = wic_worker();
                let _jxl = crate::jxl::batch_threads(2);
                while let Ok(request) = rx.recv() {
                    if canceled() {
                        break;
                    }
                    let reply = decode(request, budget(available_memory()), canceled);
                    if canceled() || tx.send(reply).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            requests,
            replies,
            pending: false,
        })
    }

    pub fn start(&mut self, path: &Path, scratch: &Scratch) {
        debug_assert!(!self.pending);
        self.pending = self
            .requests
            .send(Request {
                path: path.to_owned(),
                scratch: scratch.clone(),
            })
            .is_ok();
    }

    pub fn take(&mut self) -> Reply {
        if !std::mem::take(&mut self.pending) {
            return Ok(None);
        }
        self.replies.recv().unwrap_or(Ok(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookahead_is_disabled_under_pressure_and_capped_when_roomy() {
        assert_eq!(budget(0), 0);
        assert_eq!(budget(1536 * MIB), 0);
        assert_eq!(budget(2560 * MIB), 64 * MIB);
        assert_eq!(budget(16_384 * MIB), 128 * MIB);
    }

    #[test]
    fn no_speculative_read_when_canceled_or_budget_exhausted() {
        let path = std::env::current_exe().unwrap();
        for (limit, stopped) in [(0, false), (128 * MIB, true)] {
            let request = Request {
                path: path.clone(),
                scratch: Scratch::default(),
            };
            assert!(decode(request, limit, &|| stopped).unwrap().is_none());
        }
    }

    #[test]
    fn remote_and_unqualified_paths_are_ineligible_for_lookahead() {
        for input in [
            r"\\nas\share\input.avif",
            r"\\?\UNC\nas\share\input.jxl",
            "relative.heic",
        ] {
            assert!(!Key::fixed_drive(Path::new(input)));
        }
    }
}
