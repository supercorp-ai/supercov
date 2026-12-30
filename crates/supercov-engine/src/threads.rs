//! Threads that are joined, never detached.
//!
//! glibc before 2.43 (BZ #19951, Ubuntu 24.04 ships 2.39) frees a thread's
//! control block twice when `pthread_detach` meets the thread's own exit:
//! a later thread reusing that block is then marked detached, and joining
//! it fails with EINVAL ("failed to join thread: Invalid argument"), or the
//! process crashes. Rust detaches every thread whose handle is dropped, so
//! a short worker whose handle is let go is enough. Every thread here is
//! spawned through this module (Clippy refuses `std::thread::spawn` and
//! `Scope::spawn` elsewhere). A scoped thread is joined when its handle is
//! dropped. Any other thread nobody joins is kept, as before without
//! waiting for it, and joined once it has ended.

use std::sync::Mutex;
use std::thread::{JoinHandle, Scope, ScopedJoinHandle};

/// A joined thread's panic, raised again in the thread that joined it, as
/// it was: `handle.join().unwrap_or_else(threads::rethrow)`.
pub fn rethrow<T>(panic: Box<dyn std::any::Any + Send>) -> T {
    std::panic::resume_unwind(panic)
}

/// A thread never detached: dropped unjoined, it is kept and joined once it
/// has ended, as [`background`]'s, without waiting for it.
#[must_use = "keep the thread to join it, or start it with threads::background"]
pub struct Thread<T: Send + 'static>(Option<JoinHandle<T>>);

impl<T: Send + 'static> Thread<T> {
    pub fn join(mut self) -> std::thread::Result<T> {
        self.0.take().expect("joined once").join()
    }

    pub fn is_finished(&self) -> bool {
        self.0.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl<T: Send + 'static> Thread<T> {
    /// No longer waited for: joined once it has ended, as [`background`]'s.
    pub fn release(self) {
        drop(self);
    }
}

impl<T: Send + 'static> std::fmt::Debug for Thread<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("Thread").field(&self.0).finish()
    }
}

impl<T: Send + 'static> Drop for Thread<T> {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            keep(&BACKGROUND, handle);
        }
    }
}

/// A scoped thread joined when its handle is dropped, never detached.
#[must_use = "a thread dropped here is waited for at once; keep its handle and join it"]
pub struct ScopedThread<'scope, T>(Option<ScopedJoinHandle<'scope, T>>);

impl<T> ScopedThread<'_, T> {
    pub fn join(mut self) -> std::thread::Result<T> {
        self.0.take().expect("joined once").join()
    }

    pub fn is_finished(&self) -> bool {
        self.0.as_ref().is_none_or(ScopedJoinHandle::is_finished)
    }
}

impl<T> Drop for ScopedThread<'_, T> {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            raise_unless_unwinding(handle.join());
        }
    }
}

fn raise_unless_unwinding<T>(joined: std::thread::Result<T>) {
    if let Err(panic) = joined
        && !std::thread::panicking()
    {
        std::panic::resume_unwind(panic)
    }
}

#[allow(clippy::disallowed_methods)] // the one place threads start
pub fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Thread<T> {
    Thread(Some(std::thread::spawn(work)))
}

#[allow(clippy::disallowed_methods)] // the one place threads start
pub fn spawn_named<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<Thread<T>> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .map(|handle| Thread(Some(handle)))
}

#[allow(clippy::disallowed_methods)] // the one place threads start
pub fn spawn_scoped<'scope, T: Send + 'scope>(
    scope: &'scope Scope<'scope, '_>,
    work: impl FnOnce() -> T + Send + 'scope,
) -> ScopedThread<'scope, T> {
    ScopedThread(Some(scope.spawn(work)))
}

/// `workers` threads each running `work`, all joined before this returns;
/// a worker's panic is raised again here.
pub fn run_workers(workers: usize, work: impl Fn() + Sync) {
    std::thread::scope(|scope| {
        let running = (0..workers)
            .map(|_| spawn_scoped(scope, &work))
            .collect::<Vec<_>>();
        running
            .into_iter()
            .for_each(|worker| worker.join().unwrap_or_else(rethrow));
    });
}

/// What `beside` and `work` return, `beside` on a thread of its own: two
/// programs started together take the longer one's time.
pub fn both<A: Send, B>(beside: impl FnOnce() -> A + Send, work: impl FnOnce() -> B) -> (A, B) {
    if crate::fault::in_turn() {
        return (beside(), work());
    }
    std::thread::scope(|scope| {
        let beside = spawn_scoped(scope, beside);
        let worked = work();
        (beside.join().unwrap_or_else(rethrow), worked)
    })
}

/// A thread nobody waits for, whatever it returns.
trait Kept: Send {
    fn has_ended(&self) -> bool;
    fn join(self: Box<Self>);
}

impl<T: Send + 'static> Kept for JoinHandle<T> {
    fn has_ended(&self) -> bool {
        self.is_finished()
    }

    fn join(self: Box<Self>) {
        // An ended thread's panic was its own: it already printed it.
        drop(JoinHandle::join(*self));
    }
}

/// Threads nobody waits for, kept until they have ended and joined then.
static BACKGROUND: Mutex<Vec<Box<dyn Kept>>> = Mutex::new(Vec::new());

/// A thread nobody waits for: it is never detached, but joined by a later
/// call here once it has ended, or left to the process's exit.
pub fn background(work: impl FnOnce() + Send + 'static) {
    spawn(work).release();
}

/// [`background`], with a name for the thread.
pub fn background_named(name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    spawn_named(name, work).map(Thread::release)
}

/// Keeps `thread` in `kept`, joining the ones there that have ended.
fn keep<T: Send + 'static>(kept: &Mutex<Vec<Box<dyn Kept>>>, thread: JoinHandle<T>) {
    let mut kept = kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (ended, running): (Vec<_>, Vec<_>) = std::mem::take(&mut *kept)
        .into_iter()
        .partition(|kept| kept.has_ended());
    *kept = running;
    kept.push(Box::new(thread));
    drop(kept);
    ended.into_iter().for_each(Kept::join);
}

/// `items.iter().map(work)`, spread over the machine's cores, in order.
pub(crate) fn parallel_map<'a, T: Sync, R: Send>(
    items: &'a [T],
    work: impl Fn(&'a T) -> R + Sync,
) -> Vec<R> {
    parallel_map_up_to(items, items.len().div_ceil(64), work)
}

/// Use fewer workers when each item needs its own buffer or file.
pub(crate) fn parallel_map_up_to<'a, T: Sync, R: Send>(
    items: &'a [T],
    limit: usize,
    work: impl Fn(&'a T) -> R + Sync,
) -> Vec<R> {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    parallel_map_with(items, limit.min(cores), work)
}

/// For child processes which can spend time waiting on a deadline.
pub(crate) fn parallel_map_with<'a, T: Sync, R: Send>(
    items: &'a [T],
    limit: usize,
    work: impl Fn(&'a T) -> R + Sync,
) -> Vec<R> {
    let threads = limit.min(items.len());
    if threads <= 1 || crate::fault::in_turn() {
        return items.iter().map(work).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done = std::thread::scope(|scope| {
        let workers = (0..threads)
            .map(|_| {
                spawn_scoped(scope, || {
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

/// [`parallel_map_up_to`] every item, for work that goes as deep as what it
/// reads is nested, and items of which one may be most of the work.
#[allow(clippy::disallowed_methods)] // the one place threads start
pub(crate) fn parallel_deep<'a, T: Sync, R: Send>(
    items: &'a [T],
    work: impl Fn(&'a T) -> R + Sync,
) -> Vec<R> {
    const STACK: usize = 256 << 20;
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let threads = if crate::fault::in_turn() { 1 } else { threads };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let next = || next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut done = std::thread::scope(|scope| {
        let run = || {
            let items = std::iter::from_fn(|| {
                let index = next();
                Some((index, items.get(index)?))
            });
            items
                .map(|(index, item)| (index, work(item)))
                .collect::<Vec<_>>()
        };
        let workers = (0..threads.min(items.len()))
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(STACK)
                    .spawn_scoped(scope, run)
                    .expect("a thread starts")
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

/// `work` of each of `items` on the machine's cores, each result handed to
/// `take` in the items' order once those before it are; the first one `take`
/// refuses ends it. A worker's panic is raised again here.
pub(crate) fn parallel_in_order<'a, T: Sync, R: Send, E>(
    items: &'a [T],
    work: impl Fn(&'a T) -> R + Sync,
    mut take: impl FnMut(R) -> Result<(), E>,
) -> Result<(), E> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(items.len());
    if threads <= 1 || crate::fault::in_turn() {
        return items.iter().map(work).try_for_each(take);
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (done, results) = std::sync::mpsc::channel();
        let workers = (0..threads)
            .map(|_| {
                let (done, next, work) = (done.clone(), &next, &work);
                spawn_scoped(scope, move || {
                    std::iter::repeat_with(|| {
                        next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    })
                    .map_while(|index| Some((index, items.get(index)?)))
                    .map(|(index, item)| done.send((index, work(item))))
                    .take_while(Result::is_ok)
                    .for_each(drop);
                })
            })
            .collect::<Vec<_>>();
        drop(done);
        let mut early = std::collections::BTreeMap::new();
        let mut due = 0;
        let taken = results.into_iter().try_for_each(|(index, result)| {
            early.insert(index, result);
            while let Some(result) = early.remove(&due) {
                take(result)?;
                due += 1;
            }
            Ok(())
        });
        // Those still at work, where one was refused, stop at their next
        // result: nobody takes it any more.
        workers
            .into_iter()
            .for_each(|worker| worker.join().unwrap_or_else(rethrow));
        taken
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_joined_thread_s_panic_is_raised_again_as_it_was() {
        let raised = std::panic::catch_unwind(|| {
            super::spawn(|| std::panic::panic_any("lost"))
                .join()
                .unwrap_or_else(super::rethrow::<()>)
        });
        assert_eq!(raised.unwrap_err().downcast_ref::<&str>(), Some(&"lost"));
    }

    #[test]
    fn a_dropped_thread_is_waited_for_and_its_panic_raised() {
        let ran = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            drop(super::spawn_scoped(scope, || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                ran.fetch_add(1, Ordering::SeqCst)
            }));
            assert_eq!(ran.load(Ordering::SeqCst), 1, "the drop waited for it");
        });
        let raised = std::panic::catch_unwind(|| {
            std::thread::scope(|scope| drop(super::spawn_scoped(scope, || panic!("lost"))))
        });
        assert_eq!(raised.unwrap_err().downcast_ref::<&str>(), Some(&"lost"));
        // Dropped while this thread unwinds: its own panic is the one raised.
        let raised = std::panic::catch_unwind(|| {
            std::thread::scope(|scope| {
                let failed = super::spawn_scoped(scope, || panic!("second"));
                while !failed.is_finished() {
                    std::thread::yield_now();
                }
                std::panic::panic_any("first")
            })
        });
        assert_eq!(raised.unwrap_err().downcast_ref::<&str>(), Some(&"first"));
        // Any other thread dropped unjoined is not waited for.
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let held = super::spawn(move || wait.recv().is_ok());
        assert!(format!("{held:?}").starts_with("Thread("));
        drop(held);
        drop(release);
    }

    /// With a fault set, what threads would share is done in turn, on this
    /// one: the fault's Nth call is then the same one each time.
    #[test]
    fn a_fault_set_makes_threads_work_in_turn() {
        let here = || std::thread::current().id();
        let apart = super::both(here, here);
        assert!(apart.0 != apart.1 && apart.1 == here());
        let items = [(); 200];
        let threads = |_: &()| here();
        crate::fault::during("elsewhere", || {
            assert_eq!(super::both(here, here), (here(), here()));
            assert_eq!(super::parallel_map(&items, threads), [here(); 200]);
        });
    }

    /// Results come in the items' order whichever is done first, from other
    /// threads unless there is one item or a fault is set, and no more of
    /// them once one is refused.
    #[test]
    fn results_are_taken_in_order_until_one_is_refused() {
        let here = std::thread::current().id();
        let items = (0..200).collect::<Vec<u64>>();
        let in_order = |items: &[u64], refused: u64| {
            let mut taken = Vec::new();
            let ended = super::parallel_in_order(
                items,
                |item| {
                    // The first of each few is the last one done.
                    std::thread::sleep(std::time::Duration::from_micros(
                        300 * u64::from(item % 4 == 0),
                    ));
                    (*item, std::thread::current().id())
                },
                |(item, thread)| {
                    taken.push((item, thread == here));
                    if item == refused { Err(item) } else { Ok(()) }
                },
            );
            (ended, taken)
        };
        let (ended, taken) = in_order(&items, u64::MAX);
        assert_eq!(ended, Ok(()));
        assert_eq!(
            taken,
            items.iter().map(|item| (*item, false)).collect::<Vec<_>>()
        );
        let (ended, taken) = in_order(&items, 9);
        assert_eq!((ended, taken.len()), (Err(9), 10));
        assert_eq!(in_order(&items[..1], u64::MAX), (Ok(()), vec![(0, true)]));
        crate::fault::during("elsewhere", || {
            let (ended, taken) = in_order(&items, 9);
            assert_eq!((ended, taken.len()), (Err(9), 10));
            assert!(taken.iter().all(|(_, on_this_one)| *on_this_one));
        });
        // A result that never comes is no result left out.
        let lost = std::panic::catch_unwind(|| {
            super::parallel_in_order(
                &items,
                |item| assert_ne!(*item, 40, "lost"),
                |()| Ok::<_, ()>(()),
            )
        });
        assert!(lost.is_err());
    }

    #[test]
    fn every_worker_runs_and_background_threads_are_joined_once_ended() {
        let ran = AtomicUsize::new(0);
        super::run_workers(3, || {
            ran.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(ran.load(Ordering::SeqCst), 3);
        super::background(|| ());
        super::background_named("supercov-test", || ()).unwrap();
        let kept = std::sync::Mutex::new(Vec::new());
        let mut first = super::spawn(|| panic!("its own"));
        super::keep(&kept, first.0.take().unwrap());
        while !kept.lock().unwrap()[0].has_ended() {
            std::thread::yield_now();
        }
        super::keep(&kept, super::spawn(|| 1).0.take().unwrap());
        assert_eq!(kept.lock().unwrap().len(), 1, "the ended one was joined");
    }
}
