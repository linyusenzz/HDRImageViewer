//! A libjxl worker pool is exclusive to a single codec while checked out.
//! Keep idle pools here instead of joining native threads in a TLS destructor
//! (which can run under the Windows loader lock).
use super::{Handle, Owned, Threads};
use std::{cell::Cell, ptr, sync::Mutex};

thread_local! {
    static BATCH_WORKERS: Cell<usize> = const { Cell::new(1) };
}

/// Share the logical processor budget among simultaneous batch jobs.
pub(crate) fn batch_threads(workers: usize) -> impl Drop {
    struct Restore(usize, std::marker::PhantomData<*mut ()>);
    impl Drop for Restore {
        fn drop(&mut self) {
            BATCH_WORKERS.set(self.0);
        }
    }
    Restore(
        BATCH_WORKERS.replace(workers.max(1)),
        std::marker::PhantomData,
    )
}

fn thread_count(cores: usize, preview: bool) -> usize {
    (cores / BATCH_WORKERS.get()).clamp(1, if preview { 4 } else { 12 })
}

struct Pool {
    handle: Owned,
    count: usize,
}

// SAFETY: JxlThreadParallelRunner has no thread affinity. Its only constraint
// is one caller at a time. An idle Pool can move between workers via the mutex,
// but is never shared between concurrent decoder/encoder calls.
unsafe impl Send for Pool {}

static IDLE: Mutex<Vec<Pool>> = Mutex::new(Vec::new());

pub(super) struct Lease(Option<Pool>);

impl Lease {
    pub(super) fn acquire(api: &Threads, preview: bool) -> Option<Self> {
        let count = thread_count(
            std::thread::available_parallelism().map_or(2, usize::from),
            preview,
        );
        {
            let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = idle.iter().position(|p| p.count == count) {
                return Some(Self(Some(idle.swap_remove(i))));
            }
        }
        // SAFETY: use the default allocator and pair the pool with its destructor.
        let raw = unsafe { (api.JxlThreadParallelRunnerCreate)(ptr::null_mut(), count) };
        (!raw.is_null()).then(|| {
            Self(Some(Pool {
                handle: Owned(raw, api.JxlThreadParallelRunnerDestroy),
                count,
            }))
        })
    }

    pub(super) fn raw(&self) -> Handle {
        self.0.as_ref().unwrap().handle.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // One foreground decode, a filmstrip request and two export workers.
        // Destroy any displaced pool outside the mutex.
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        let old = (idle.len() >= 4).then(|| idle.remove(0));
        idle.push(self.0.take().unwrap());
        drop(idle);
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_threads_share_the_cpu_and_restore_the_previous_limit() {
        assert_eq!(thread_count(16, false), 12);
        {
            let _guard = batch_threads(2);
            assert_eq!(thread_count(16, false), 8);
            assert_eq!(thread_count(16, true), 4);
            assert_eq!(thread_count(1, false), 1);
        }
        assert_eq!(thread_count(16, false), 12);
    }
}
