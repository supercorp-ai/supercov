//! What a joined thread hands back when it panicked, and work spread over
//! the machine's cores or left to another thread.

use std::sync::atomic::{AtomicBool, Ordering};

/// Set once a process will end after the work in hand: what it releases
/// then is left to the exit, which frees all of it at once.
static ENDS_AFTER: AtomicBool = AtomicBool::new(false);

/// This process ends after the work in hand (a `supercov run` that exits once
/// its run is published): what [`release`] is given from now on is not freed
/// one allocation at a time, beside the work, but by the exit.
pub fn ends_after_this() {
    ENDS_AFTER.store(true, Ordering::Relaxed);
}

/// `value`, gigabytes of small allocations on a large run, freed on a thread
/// of its own, so that freeing it is nobody's wait -- or, in a process that
/// ends after the work in hand ([`ends_after_this`]), not freed at all: the
/// exit frees it, and freeing it beside publication was seconds of a core a
/// large run's publication shared.
pub(crate) fn release<T: Send + 'static>(value: T) {
    if ENDS_AFTER.load(Ordering::Relaxed) {
        std::mem::forget(value);
    } else {
        std::thread::spawn(move || drop(value));
    }
}

/// A joined thread's panic, raised again in the thread that joined it, as
/// it was: `handle.join().unwrap_or_else(threads::rethrow)`.
pub(crate) fn rethrow<T>(panic: Box<dyn std::any::Any + Send>) -> T {
    std::panic::resume_unwind(panic)
}

/// `items.iter().map(work)`, spread over the machine's cores, in order.
pub(crate) fn parallel_map<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(items.len().div_ceil(64).max(1));
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done = std::thread::scope(|scope| {
        let workers = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            break done;
                        };
                        done.push((index, work(item)));
                    }
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_else(rethrow))
            .collect::<Vec<_>>()
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_joined_thread_s_panic_is_raised_again_as_it_was() {
        let raised = std::panic::catch_unwind(|| {
            std::thread::spawn(|| std::panic::panic_any("lost"))
                .join()
                .unwrap_or_else(super::rethrow::<()>)
        });
        assert_eq!(raised.unwrap_err().downcast_ref::<&str>(), Some(&"lost"));
    }
}
