//! Saving off the tick threads: a hook hands over a snapshot and one thread writes the latest.

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Between attempts at a write that failed.
const RETRY: Duration = Duration::from_secs(1);
/// Longer after a panic, which the server logs every time.
const PANIC_RETRY: Duration = Duration::from_secs(30);
/// Attempts left once the saver is closing: a broken disk must not hold the server open.
const CLOSING_ATTEMPTS: u32 = 5;
/// How long closing waits for the writers, all of them together.
pub const CLOSE_WAIT: Duration = Duration::from_secs(3);

#[cfg(test)]
thread_local! {
    /// How many of this thread's next thread starts fail.
    pub static FAIL_STARTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

type Write<T> = dyn Fn(&T) -> io::Result<()> + Send + Sync;

struct Slot<T> {
    next: Option<T>,
    closed: bool,
}

struct Shared<T> {
    slot: Mutex<Slot<T>>,
    wake: Condvar,
    write: Box<Write<T>>,
}

impl<T> Shared<T> {
    fn slot(&self) -> MutexGuard<'_, Slot<T>> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes until closed with nothing left. A snapshot is held until its write is confirmed
    /// or a newer one replaces it.
    fn run(&self) {
        let (mut failing, mut closing_attempts) = (false, 0);
        loop {
            let mut slot = self.slot();
            while slot.next.is_none() && !slot.closed {
                slot = self.wake.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
            let Some(next) = slot.next.take() else {
                return;
            };
            drop(slot);
            let (error, delay) = match catch_unwind(AssertUnwindSafe(|| (self.write)(&next))) {
                Ok(Ok(())) => {
                    failing = false;
                    continue;
                }
                Ok(Err(error)) => (error.to_string(), RETRY),
                Err(_) => ("the writer panicked".to_owned(), PANIC_RETRY),
            };
            if !failing {
                eprintln!("[staff-tools] saving, will retry: {error}");
                failing = true;
            }
            let mut slot = self.slot();
            if slot.closed {
                closing_attempts += 1;
                if closing_attempts >= CLOSING_ATTEMPTS {
                    eprintln!("[staff-tools] !! not saved: {error}");
                    slot.next = None;
                    return;
                }
            }
            slot.next.get_or_insert(next);
            if slot.closed {
                drop(slot);
                std::thread::sleep(RETRY / 10);
            } else {
                drop(self.wake.wait_timeout_while(slot, delay, |s| !s.closed));
            }
        }
    }
}

/// Snapshots waiting to be written are replaced by newer ones. Closing writes the last.
pub struct Saver<T> {
    shared: Arc<Shared<T>>,
    thread: Option<JoinHandle<()>>,
    /// The last start failed: logged once, not at every try.
    no_thread: bool,
    /// Closing ran out of time: the thread is left to itself and no other one is started.
    abandoned: bool,
}

impl<T: Send + 'static> Saver<T> {
    pub fn new(write: impl Fn(&T) -> io::Result<()> + Send + Sync + 'static) -> Self {
        Self {
            shared: Arc::new(Shared {
                slot: Mutex::new(Slot {
                    next: None,
                    closed: false,
                }),
                wake: Condvar::new(),
                write: Box::new(write),
            }),
            thread: None,
            no_thread: false,
            abandoned: false,
        }
    }

    /// Never waits for the disk. The thread starts at the first save.
    pub fn save(&mut self, snapshot: T) {
        self.shared.slot().next = Some(snapshot);
        self.start();
        self.shared.wake.notify_one();
    }

    /// Starts the thread a waiting snapshot lacks: the server tick asks once a second.
    pub fn revive(&mut self) {
        if self.shared.slot().next.is_some() {
            self.start();
        }
    }

    fn start(&mut self) {
        if self.abandoned || self.thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let shared = self.shared.clone();
        let builder = std::thread::Builder::new().name("staff-tools-save".into());
        #[cfg(test)]
        let builder = if FAIL_STARTS.get() > 0 {
            FAIL_STARTS.set(FAIL_STARTS.get() - 1);
            // More stack than there is address space.
            builder.stack_size(usize::MAX / 2)
        } else {
            builder
        };
        match builder.spawn(move || shared.run()) {
            Ok(thread) => {
                self.thread = Some(thread);
                self.no_thread = false;
            }
            Err(error) => {
                if !self.no_thread {
                    eprintln!("[staff-tools] no save thread, will retry: {error}");
                }
                self.thread = None;
                self.no_thread = true;
            }
        }
    }
}

impl<T> Saver<T> {
    /// Waits until `deadline` for the thread to write what is left.
    fn finish(&mut self, deadline: Instant) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                eprintln!("[staff-tools] !! still saving after the wait; going on without it");
                self.abandoned = true;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = thread.join();
    }

    fn signal_close(&mut self) {
        self.shared.slot().closed = true;
        self.shared.wake.notify_one();
    }
}

/// Closes both, which write at the same time, and waits `CLOSE_WAIT` for them together.
pub fn close_all<A: Send + 'static, B: Send + 'static>(a: &mut Saver<A>, b: Option<&mut Saver<B>>) {
    let deadline = Instant::now() + CLOSE_WAIT;
    a.begin_close();
    if let Some(b) = b {
        b.begin_close();
        a.finish(deadline);
        b.finish(deadline);
    } else {
        a.finish(deadline);
    }
}

impl<T: Send + 'static> Saver<T> {
    fn begin_close(&mut self) {
        self.signal_close();
        if self.shared.slot().next.is_some() {
            self.start();
            // No thread to be had: this is the last chance to write it.
            if self.thread.is_none() && !self.abandoned {
                self.shared.run();
            }
        }
    }
}

impl<T> Drop for Saver<T> {
    fn drop(&mut self) {
        self.signal_close();
        self.finish(Instant::now() + CLOSE_WAIT);
        // Writes here what no thread ever took.
        if !self.abandoned {
            self.shared.run();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_stalled_write_holds_up_no_save_and_closing_writes_the_latest() {
        let (started, writing) = mpsc::channel();
        let (release, stalled) = mpsc::channel::<()>();
        let stalled = Mutex::new(stalled);
        let written = Arc::new(Mutex::new(Vec::new()));
        let seen = written.clone();
        let mut saver = Saver::new(move |&n: &u32| {
            let _ = started.send(());
            let _ = stalled.lock().unwrap().recv_timeout(Duration::from_secs(5));
            seen.lock().unwrap().push(n);
            Ok(())
        });
        saver.save(1);
        writing.recv_timeout(Duration::from_secs(5)).unwrap();
        saver.save(2);
        saver.save(3);
        assert!(written.lock().unwrap().is_empty(), "a save waited");
        drop(release);
        drop(saver);
        assert_eq!(*written.lock().unwrap(), [1, 3]);
    }

    #[test]
    fn a_failed_write_is_tried_again_while_closing() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let seen = written.clone();
        let tries = Mutex::new(0);
        let mut saver = Saver::new(move |&n: &u32| {
            let mut tries = tries.lock().unwrap();
            *tries += 1;
            if *tries < 3 {
                return Err(io::Error::other("full"));
            }
            seen.lock().unwrap().push(n);
            Ok(())
        });
        saver.save(7);
        drop(saver);
        assert_eq!(*written.lock().unwrap(), [7]);
    }

    #[test]
    fn a_snapshot_waits_for_a_thread_that_would_not_start() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let seen = written.clone();
        let mut saver = Saver::new(move |&n: &u32| {
            seen.lock().unwrap().push(n);
            Ok(())
        });
        FAIL_STARTS.set(2);
        saver.save(7);
        saver.revive();
        assert!(written.lock().unwrap().is_empty());
        saver.revive();
        let deadline = Instant::now() + Duration::from_secs(5);
        while written.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "never written");
            std::thread::yield_now();
        }
        assert_eq!(*written.lock().unwrap(), [7]);
    }

    #[test]
    fn a_snapshot_outlives_a_panicking_write() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let seen = written.clone();
        let (panicking, panicked) = mpsc::channel();
        let first = std::sync::atomic::AtomicBool::new(true);
        let mut saver = Saver::new(move |&n: &u32| {
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let _ = panicking.send(());
                panic!("writer");
            }
            seen.lock().unwrap().push(n);
            Ok(())
        });
        saver.save(7);
        panicked.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(saver);
        assert_eq!(*written.lock().unwrap(), [7]);
    }
}
