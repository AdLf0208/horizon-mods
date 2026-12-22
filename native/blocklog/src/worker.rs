//! The database's two threads: one writer, which takes the records the game thread queues and writes
//! them in batches, and purges; and one reader, which runs lookups. The game thread only sends to
//! them and, at each tick's end, collects the answers.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use crate::record::{Record, now};
use crate::store::{self, Filter, Ids, LookupError, Op, Page, Plan, Selection};

/// Who asked: a player, or the server's console.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Asker {
    Player(u128),
    Console,
}

/// What a lookup's answer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// `/co lookup`: lines in chat.
    Lookup,
    /// A click while inspecting: lines in chat, with the block's position in the header.
    Inspect([i32; 3]),
    /// `/co menu`: a new menu, or the window that requested a page turn.
    Menu(Option<i32>),
}

/// An answer, collected on the game thread.
#[derive(Debug)]
pub enum Answer {
    Page {
        to: Asker,
        shown: Shown,
        filter: Filter,
        result: Result<Page, LookupError>,
    },
    Purged {
        to: Asker,
        result: Result<u64, LookupError>,
    },
    /// What a rollback or restore will write.
    Plan {
        to: Asker,
        op: Op,
        preview: bool,
        /// `#confirm` was given (or the plan was already confirmed): no row cap.
        confirmed: bool,
        result: Result<Plan, LookupError>,
    },
}

/// A purge: rows older than `before` (any age with None) of `users` (everyone's with none).
pub struct PurgeOrder {
    pub before: Option<i64>,
    pub users: Vec<String>,
}

enum ToWriter {
    Record(Record),
    Purge {
        to: Asker,
        order: PurgeOrder,
    },
    /// Plans run on the writer, after every record sent before them is written.
    Plan {
        to: Asker,
        op: Op,
        preview: bool,
        confirmed: bool,
        with_items: bool,
        limit: Option<u64>,
        selection: Selection,
    },
    Mark {
        ids: Vec<i64>,
        rolled_back: bool,
    },
    Stop,
}

struct Query {
    to: Asker,
    shown: Shown,
    filter: Filter,
    page: u32,
    per_page: u32,
}

/// How the writer batches and keeps.
#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    pub batch_size: usize,
    pub flush: Duration,
    /// 0: keep forever.
    pub retention_days: u32,
}

/// The running threads. Dropping it without `stop` leaves the threads to end when their channels
/// close; `stop` also waits for the last batch.
pub struct Worker {
    writer: Sender<ToWriter>,
    reader: Sender<Query>,
    answers: Arc<Mutex<Vec<Answer>>>,
    threads: Vec<JoinHandle<()>>,
    /// Set when the writer thread has ended (it panicked): nothing is being recorded.
    writer_ended: Arc<AtomicBool>,
    /// Whether the dead writer has been logged yet.
    reported: AtomicBool,
    /// Records sent and not yet taken by the writer.
    queued: Arc<AtomicUsize>,
    /// Records dropped because the queue was full, since the last report of them.
    dropped: AtomicU64,
}

/// The most records that wait for the writer. A writer slower than the game (a slow disk, a long
/// purge or plan) would otherwise grow the queue without end; past this the newest records are
/// dropped and counted, and the game thread never waits.
const MAX_QUEUED: usize = 250_000;

/// Sets its flag when dropped, so a writer that panics is noticed.
struct EndFlag(Arc<AtomicBool>);

impl Drop for EndFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// How many flushes in a row may fail before the batch is dropped.
const MAX_FAILED_FLUSHES: u32 = 5;

/// How often the writer applies the retention.
const RETENTION_EVERY: Duration = Duration::from_secs(3600);

impl Worker {
    /// Opens (or creates) the database at `path` and starts the threads.
    pub fn start(path: &Path, tuning: Tuning) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let queued = Arc::new(AtomicUsize::new(0));
        let mut write = Connection::open(path).map_err(|e| e.to_string())?;
        store::open(&write).map_err(|e| e.to_string())?;
        let read = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| e.to_string())?;
        read.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        let answers = Arc::new(Mutex::new(Vec::new()));
        let (writer, writes) = mpsc::channel();
        let (reader, reads) = mpsc::channel();
        let mut threads = Vec::new();
        let out = answers.clone();
        let writer_ended = Arc::new(AtomicBool::new(false));
        let end = EndFlag(writer_ended.clone());
        let taken = queued.clone();
        threads.push(
            std::thread::Builder::new()
                .name("blocklog writer".into())
                .spawn(move || {
                    let _end = end;
                    write_loop(&mut write, &writes, &out, &taken, tuning);
                })
                .map_err(|e| e.to_string())?,
        );
        let out = answers.clone();
        threads.push(
            std::thread::Builder::new()
                .name("blocklog lookups".into())
                .spawn(move || read_loop(&read, &reads, &out))
                .map_err(|e| e.to_string())?,
        );
        Ok(Self {
            writer,
            reader,
            answers,
            threads,
            writer_ended,
            reported: AtomicBool::new(false),
            queued,
            dropped: AtomicU64::new(0),
        })
    }

    /// Whether the writer thread is alive to take records.
    pub fn recording(&self) -> bool {
        !self.writer_ended.load(Ordering::SeqCst)
    }

    pub fn record(&self, record: Record) {
        if self.queued.load(Ordering::Relaxed) >= MAX_QUEUED {
            if self.dropped.fetch_add(1, Ordering::Relaxed) == 0 {
                eprintln!(
                    "[blocklog] the writer is {MAX_QUEUED} records behind: new records are dropped until it catches up"
                );
            }
            return;
        }
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            eprintln!("[blocklog] the writer caught up; {dropped} records were dropped");
        }
        self.queued.fetch_add(1, Ordering::Relaxed);
        if self.writer.send(ToWriter::Record(record)).is_err()
            && !self.reported.swap(true, Ordering::SeqCst)
        {
            eprintln!("[blocklog] the writer thread has ended: records are no longer being logged");
        }
    }

    pub fn purge(&self, to: Asker, order: PurgeOrder) {
        let _ = self.writer.send(ToWriter::Purge { to, order });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn plan(
        &self,
        to: Asker,
        op: Op,
        preview: bool,
        confirmed: bool,
        with_items: bool,
        limit: Option<u64>,
        selection: Selection,
    ) {
        let _ = self.writer.send(ToWriter::Plan {
            to,
            op,
            preview,
            confirmed,
            with_items,
            limit,
            selection,
        });
    }

    /// Marks the rows an operation wrote: rolled back, or not any more.
    pub fn mark(&self, ids: Vec<i64>, rolled_back: bool) {
        let _ = self.writer.send(ToWriter::Mark { ids, rolled_back });
    }

    pub fn lookup(&self, to: Asker, shown: Shown, filter: Filter, page: u32, per_page: u32) {
        let _ = self.reader.send(Query {
            to,
            shown,
            filter,
            page,
            per_page,
        });
    }

    /// The answers ready since the last call.
    pub fn answers(&self) -> Vec<Answer> {
        std::mem::take(&mut *self.answers.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Writes what is queued and ends the threads.
    pub fn stop(mut self) {
        let _ = self.writer.send(ToWriter::Stop);
        let (reader, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.reader, reader));
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Writes the batch. A failed write keeps it for the next flush; after `MAX_FAILED_FLUSHES` in a
/// row it is dropped, with the count logged.
fn flush(conn: &mut Connection, ids: &mut Ids, batch: &mut Vec<Record>, failed: &mut u32) {
    if batch.is_empty() {
        return;
    }
    match store::insert(conn, ids, batch) {
        Ok(()) => {
            *failed = 0;
            batch.clear();
        }
        Err(e) => {
            // The ids cached may name rows the failed transaction rolled back.
            *ids = Ids::default();
            *failed += 1;
            if *failed >= MAX_FAILED_FLUSHES {
                eprintln!(
                    "[blocklog] LOST {} records: {} writes in a row failed, the last with: {e}",
                    batch.len(),
                    *failed
                );
                batch.clear();
                *failed = 0;
            } else {
                eprintln!(
                    "[blocklog] could not write {} records (attempt {} of {MAX_FAILED_FLUSHES}, will retry): {e}",
                    batch.len(),
                    *failed
                );
            }
        }
    }
}

/// A batch this large that also took [`GATHER_SPAN`] to arrive shows records coming one after
/// another: the writer then naps between them ([`gather`]). A smaller batch, or one burst, waits
/// on the channel, which costs less than napping while records are few.
const GATHER_AFTER: usize = 16;
const GATHER_SPAN: Duration = Duration::from_millis(20);
/// How long the writer naps when its queue is empty while records keep coming.
const GATHER_NAP: Duration = Duration::from_millis(100);

/// How long until `deadline`.
fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// The next message before `deadline`. On an empty queue it naps first: blocking on the channel
/// straight away would wake the writer (and cost its sender the wake-up) for nearly every record.
/// Nothing arriving during a whole nap leaves it blocked on the channel.
fn gather(rx: &Receiver<ToWriter>, deadline: Instant) -> Result<ToWriter, RecvTimeoutError> {
    match rx.try_recv() {
        Ok(message) => Ok(message),
        Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
        Err(TryRecvError::Empty) => {
            std::thread::sleep(left(deadline).min(GATHER_NAP));
            rx.recv_timeout(left(deadline))
        }
    }
}

fn write_loop(
    conn: &mut Connection,
    rx: &Receiver<ToWriter>,
    answers: &Mutex<Vec<Answer>>,
    queued: &AtomicUsize,
    tuning: Tuning,
) {
    let mut ids = Ids::default();
    let mut failed = 0;
    let mut batch = Vec::with_capacity(tuning.batch_size);
    let mut retained = Instant::now()
        .checked_sub(RETENTION_EVERY)
        .unwrap_or_else(Instant::now);
    loop {
        // Wait for work, then gather for up to `flush` or a full batch.
        // A batch kept after a failed write is retried at the next flush interval.
        let wait = if batch.is_empty() {
            RETENTION_EVERY
        } else {
            tuning.flush
        };
        let first = match rx.recv_timeout(wait) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let deadline = Instant::now() + tuning.flush;
        let mut next = first;
        let mut stop = false;
        while let Some(message) = next.take() {
            match message {
                ToWriter::Record(record) => {
                    queued.fetch_sub(1, Ordering::Relaxed);
                    batch.push(record);
                }
                ToWriter::Purge { to, order } => {
                    flush(conn, &mut ids, &mut batch, &mut failed);
                    let result = store::purge(conn, order.before, &order.users);
                    answers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(Answer::Purged { to, result });
                }
                ToWriter::Plan {
                    to,
                    op,
                    preview,
                    confirmed,
                    with_items,
                    limit,
                    selection,
                } => {
                    flush(conn, &mut ids, &mut batch, &mut failed);
                    let result = store::plan(conn, &selection, op, with_items, limit);
                    answers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(Answer::Plan {
                            to,
                            op,
                            preview,
                            confirmed,
                            result,
                        });
                }
                ToWriter::Mark {
                    ids: rows,
                    rolled_back,
                } => {
                    flush(conn, &mut ids, &mut batch, &mut failed);
                    if let Err(e) = store::mark(conn, &rows, rolled_back) {
                        eprintln!("[blocklog] could not mark {} rows: {e}", rows.len());
                    }
                }
                ToWriter::Stop => {
                    stop = true;
                    break;
                }
            }
            if batch.len() >= tuning.batch_size {
                break;
            }
            let coming = batch.len() >= GATHER_AFTER
                && tuning.flush.saturating_sub(left(deadline)) >= GATHER_SPAN;
            let message = if coming {
                gather(rx, deadline)
            } else {
                rx.recv_timeout(left(deadline))
            };
            next = match message {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    stop = true;
                    None
                }
            };
        }
        flush(conn, &mut ids, &mut batch, &mut failed);
        if stop {
            break;
        }
        if tuning.retention_days > 0 && retained.elapsed() >= RETENTION_EVERY {
            retained = Instant::now();
            let before = now() - i64::from(tuning.retention_days) * 86_400;
            if let Err(e) = store::purge(conn, Some(before), &[]) {
                eprintln!("[blocklog] retention purge failed: {e:?}");
            }
        }
    }
    flush(conn, &mut ids, &mut batch, &mut failed);
}

fn read_loop(conn: &Connection, rx: &Receiver<Query>, answers: &Mutex<Vec<Answer>>) {
    while let Ok(query) = rx.recv() {
        let result = store::lookup(conn, &query.filter, query.page, query.per_page);
        answers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Answer::Page {
                to: query.to,
                shown: query.shown,
                filter: query.filter,
                result,
            });
    }
}
