// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! One queue per agency. Workers keep a connection across files, but never
//! across an interrupted transfer. A recorded job checkpoints each attempt
//! on the worker side, even if the caller stops reading events.

mod pace;
mod transfer;

use std::{
    cmp::Reverse,
    collections::HashSet,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::Duration,
};

use tokio::{
    sync::watch,
    task::JoinSet,
    time::{Instant, sleep},
};

use crate::{
    agency::{DREAMSTIME, Kind},
    check::{self, Open, Target, Trust},
    ftps,
    preview::{self, AgencyPreview, Video},
    record::{Session, Status},
    scan::File,
    sftp,
};

use pace::Reference;

const ATTEMPTS: u8 = 3;
/// Files in a row that can fail at one agency before it gets no more. The
/// "failing" messages say three.
const FAILURES: u8 = 3;

fn backoff(attempt: u8) -> Duration {
    Duration::from_secs(1 << (attempt - 1))
}

/// `preview.send` may be narrowed to the files still to go.
pub struct Destination {
    pub preview: AgencyPreview,
    pub target: Target,
}

/// The most connections one agency gets. Agencies can suspend an account that
/// opens many at once, and real batches have only been measured at 4.
pub const MAX_CONNECTIONS: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// For each agency, not shared between them.
    pub connections: usize,
    /// Restart a transfer that has slowed to a trickle. Off until the rule
    /// has been calibrated on real uploads.
    pub restart_slow: bool,
    pub ftps: ftps::Options,
    pub sftp: sftp::Options,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connections: 4,
            restart_slow: false,
            ftps: ftps::Options::default(),
            sftp: sftp::Options::default(),
        }
    }
}

/// A file is identified by its index in the scan, never by its name.
#[derive(Debug)]
pub enum Event {
    Connected {
        agency: &'static str,
        took: Duration,
        tls: Option<ftps::TlsVersion>,
    },
    /// The first connection can learn a key even if the login then fails.
    Learned {
        agency: &'static str,
        key: sftp::HostKey,
    },
    /// No more files will start at this agency. Other agencies carry on.
    Blocked {
        agency: &'static str,
        error: Arc<check::Error>,
    },
    File {
        agency: &'static str,
        index: usize,
        attempt: u8,
        state: State,
    },
    /// No new files will start. In-flight files still finish and checkpoint.
    RecordError(io::Error),
    /// All workers have finished, including cleanup. A channel that closes
    /// without this event means the upload thread failed.
    Finished,
}

#[derive(Debug)]
pub enum State {
    Started,
    /// Absolute bytes for this attempt, not bytes to add to the last one.
    Progress {
        bytes: u64,
        bps: u64,
        slow: bool,
    },
    Retrying {
        error: Failure,
        after: Duration,
    },
    Done {
        /// Expected bytes at this agency, including any added metadata.
        size: u64,
        outcome: Outcome,
        took: Duration,
        /// The slow-transfer rule would have restarted an attempt, whether
        /// or not restarts are on.
        trickled: bool,
    },
}

#[derive(Debug)]
pub enum Outcome {
    Sent {
        /// Whether the FTPS data connection resumed its TLS session.
        resumed: Option<bool>,
        /// A fresh connection confirmed the size after a lost final reply.
        by_size: bool,
    },
    Failed(Failure),
    /// Like files not started, this file stays pending.
    Stopped,
}

/// Only `reason()` and protocol status codes are for the log.
#[derive(Debug)]
pub enum Failure {
    Connection(Arc<check::Error>),
    Source(io::Error),
    Changed,
    Exists,
    Trickle,
    Unconfirmed(Held),
    /// Couldn't establish that the partial file is gone. Don't send again.
    Cleanup(Held, Option<Arc<check::Error>>),
}

/// What is known about a file held for the user to check. Codes for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    /// Why its transfer broke off.
    pub cause: &'static str,
    /// What a new login saw under its name, or `unknown` when that check
    /// didn't finish.
    pub found: &'static str,
}

impl Failure {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Connection(e) => e.reason(),
            Self::Source(_) => "source",
            Self::Changed => "changed",
            Self::Exists => "exists",
            Self::Trickle => "trickle",
            Self::Unconfirmed(_) => "unconfirmed",
            Self::Cleanup(..) => "cleanup",
        }
    }

    pub fn held(&self) -> Option<Held> {
        match self {
            Self::Unconfirmed(held) | Self::Cleanup(held, _) => Some(*held),
            _ => None,
        }
    }

    /// `reason()`, or what lost the final reply.
    fn cause(&self) -> &'static str {
        match self {
            Self::Connection(e) => match e.as_ref() {
                check::Error::Ftps(ftps::Error::Unconfirmed(why))
                | check::Error::Sftp(sftp::Error::Unconfirmed(why)) => why,
                e => e.reason(),
            },
            _ => self.reason(),
        }
    }

    /// About this file only, so the next file can still go.
    fn file_specific(&self) -> bool {
        match self {
            Self::Source(_) | Self::Changed | Self::Exists => true,
            // The file changed while it was being sent. A read error midway
            // says more about the disk, and each costs an aborted upload.
            Self::Connection(error) => matches!(
                error.as_ref(),
                check::Error::Ftps(ftps::Error::Changed) | check::Error::Sftp(sftp::Error::Changed)
            ),
            _ => false,
        }
    }

    fn retryable(&self) -> bool {
        match self {
            Self::Connection(error) => transient(error),
            Self::Trickle => true,
            _ => false,
        }
    }
}

fn transient(error: &check::Error) -> bool {
    match error {
        check::Error::Ftps(e) => {
            use ftps::Error::*;
            match e {
                Connect(_) | Network(_) | Timeout | Broken | Stalled | Unavailable(_) => true,
                Refused(reply) | Transfer(reply) => (400..500).contains(&reply.code),
                _ => false,
            }
        }
        check::Error::Sftp(e) => {
            use sftp::Error::*;
            matches!(e, Connect(_) | Network(_) | Timeout | Broken | Stalled)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stop {
    AfterCurrent,
    Now,
}

type Signal = watch::Receiver<Option<Stop>>;

async fn stopping(signal: &mut Signal, level: Stop) {
    let _ = signal.wait_for(|s| *s >= Some(level)).await;
}

/// Read `events` until `Finished`, even after requesting a stop. Dropping
/// this handle requests an immediate stop; cleanup still runs on the thread.
pub struct Running {
    pub events: mpsc::Receiver<Event>,
    signal: watch::Sender<Option<Stop>>,
}

impl Running {
    pub fn stop(&self, how: Stop) {
        self.signal.send_modify(|s| *s = (*s).max(Some(how)));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop(Stop::Now);
    }
}

type Account = (String, u16, String);

// Keep the reservation until cleanup ends, even if the caller has dropped
// the handle and is already starting another upload.
static BUSY: Mutex<Vec<Account>> = Mutex::new(Vec::new());

struct Reservation(Vec<Account>);

impl Reservation {
    fn take(destinations: &[Destination]) -> io::Result<Self> {
        let mut busy = BUSY.lock().unwrap();
        let mut accounts = Vec::new();
        for destination in destinations {
            let target = &destination.target;
            let account = (
                target.host.to_ascii_lowercase(),
                target.port,
                target.username.clone(),
            );
            if busy.contains(&account) || accounts.contains(&account) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            accounts.push(account);
        }
        busy.extend(accounts.iter().cloned());
        Ok(Self(accounts))
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        BUSY.lock().unwrap().retain(|a| !self.0.contains(a));
    }
}

#[cfg(test)]
fn start(
    trust: Arc<Trust>,
    files: Arc<[File]>,
    destinations: Vec<Destination>,
    options: Options,
) -> io::Result<Running> {
    start_recorded(trust, files, destinations, options, None)
}

/// FTP has no conditional STOR or DELE. Keep the caller's locks through
/// cleanup, including when the receiver has gone away.
pub(crate) fn start_recorded(
    trust: Arc<Trust>,
    files: Arc<[File]>,
    destinations: Vec<Destination>,
    options: Options,
    session: Option<Session>,
) -> io::Result<Running> {
    let with_csv = session.as_ref().is_some_and(Session::with_csv);
    if !(1..=MAX_CONNECTIONS).contains(&options.connections)
        || !valid(&files, &destinations, with_csv)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let reservation = Reservation::take(&destinations)?;
    let (send, events) = mpsc::channel();
    let (signal, stop) = watch::channel(None);
    let recorder = session.map(|session| {
        Arc::new(Recorder {
            session,
            signal: signal.clone(),
        })
    });
    thread::Builder::new()
        .name("xspace-upload".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                let mut agencies = JoinSet::new();
                for destination in destinations {
                    let mut preview = destination.preview;
                    if preview.send.is_empty() {
                        continue;
                    }
                    let mut todo = Vec::with_capacity(preview.send.len());
                    for index in std::mem::take(&mut preview.send) {
                        todo.push(Delivery {
                            index,
                            size: preview.size(&files, index),
                            video: preview.videos.remove(&index).map(Arc::new),
                        });
                    }
                    // Pop from the end, largest first, then by name.
                    todo.sort_by_key(|d| (d.size, Reverse(&files[d.index].name)));
                    let job = Arc::new(Job {
                        trust: trust.clone(),
                        files: files.clone(),
                        agency: preview.agency,
                        target: destination.target,
                        options,
                        send: send.clone(),
                        recorder: recorder.clone(),
                        queue: Mutex::new(Queue {
                            todo,
                            reference: Reference::default(),
                            failures: 0,
                        }),
                    });
                    agencies.spawn(job.run(stop.clone()));
                }
                let mut ok = true;
                while let Some(result) = agencies.join_next().await {
                    ok &= matches!(result, Ok(true));
                }
                drop(reservation);
                drop(recorder);
                if ok {
                    let _ = send.send(Event::Finished);
                }
            });
        })?;
    Ok(Running { events, signal })
}

/// A stale or mismatched plan must not turn into two writers (or a delete)
/// for one remote name. Recheck before opening any connections.
fn valid(files: &[File], destinations: &[Destination], with_csv: bool) -> bool {
    let mut agencies = HashSet::new();
    destinations.iter().all(|d| {
        let agency = d.preview.agency;
        let mut names = HashSet::new();
        agencies.insert(agency.id)
            && agency.protocol == d.target.protocol
            && d.preview.send.iter().all(|&i| {
                let Some(file) = files.get(i) else {
                    return false;
                };
                let Some(name) = file.name.as_deref() else {
                    return false;
                };
                // A missing recipe must never turn a reviewed MP4 into an original.
                let rewrite = with_csv && agency.id == DREAMSTIME && file.kind == Some(Kind::Video);
                let video = d.preview.videos.get(&i);
                file.path.file_name().and_then(|n| n.to_str()) == Some(name)
                    && rewrite == video.is_some()
                    && video.is_none_or(|v| file.ext == ".mp4" && v.size > file.size)
                    && preview::check_size(file, &agency.rules, d.preview.size(files, i)).is_ok()
                    && names.insert(name.to_lowercase())
            })
    })
}

struct Delivery {
    index: usize,
    size: u64,
    video: Option<Arc<Video>>,
}

struct Queue {
    todo: Vec<Delivery>,
    reference: Reference,
    /// Files that failed in a row, not counting those about the file itself.
    failures: u8,
}

struct Recorder {
    session: Session,
    signal: watch::Sender<Option<Stop>>,
}

struct Job {
    recorder: Option<Arc<Recorder>>,
    trust: Arc<Trust>,
    files: Arc<[File]>,
    agency: &'static crate::agency::Agency,
    target: Target,
    options: Options,
    send: mpsc::Sender<Event>,
    queue: Mutex<Queue>,
}

impl Job {
    fn emit(&self, event: Event) {
        let _ = self.send.send(event);
    }

    /// Try the account once before fanning out. A wrong password shouldn't
    /// be tried by every worker, let alone once for every file.
    async fn run(self: Arc<Self>, mut stop: Signal) -> bool {
        let first = tokio::select! {
            biased;
            () = stopping(&mut stop, Stop::AfterCurrent) => return true,
            result = self.reconnect() => match result {
                Ok(open) => open,
                Err(error) => {
                    self.block(Arc::new(error));
                    return true;
                },
            },
        };
        let count = self
            .options
            .connections
            .min(self.queue.lock().unwrap().todo.len());
        let mut workers = JoinSet::new();
        workers.spawn(self.clone().work(Some(first), stop.clone()));
        for _ in 1..count {
            workers.spawn(self.clone().work(None, stop.clone()));
        }
        let mut ok = true;
        let mut last = None;
        while let Some(result) = workers.join_next().await {
            match result {
                Ok(Some(error)) => last = Some(error),
                Ok(None) => (),
                Err(_) => ok = false,
            }
        }
        if let Some(error) = last
            && stop.borrow().is_none()
        {
            self.block(error);
        }
        ok
    }

    /// The initial login and cleanup have their own retry budget. During a
    /// file attempt a failed login counts against that file's budget instead.
    async fn reconnect(&self) -> Result<Open, check::Error> {
        let mut attempt = 1;
        loop {
            match self.connect().await {
                Ok(open) => return Ok(open),
                Err(error) if attempt < ATTEMPTS && transient(&error) => {
                    sleep(backoff(attempt)).await;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn connection_error(&self, error: check::Error) -> Arc<check::Error> {
        let error = Arc::new(error);
        if !transient(&error) {
            self.block(error.clone());
        }
        error
    }

    /// Files failing one after another mean the agency, or the way there,
    /// fails them all. Each would cost a login or an aborted upload. True
    /// when this outcome stops the agency: the queue is cleared under the
    /// same lock, so no other worker starts a file in between.
    fn tally(&self, outcome: &Outcome) -> bool {
        let mut queue = self.queue.lock().unwrap();
        match outcome {
            Outcome::Sent { .. } => queue.failures = 0,
            Outcome::Failed(error) if !error.file_specific() => {
                queue.failures = queue.failures.saturating_add(1);
            }
            _ => (),
        }
        if queue.failures < FAILURES || queue.todo.is_empty() {
            return false;
        }
        queue.todo.clear();
        true
    }

    fn block(&self, error: Arc<check::Error>) {
        let mut queue = self.queue.lock().unwrap();
        if !queue.todo.is_empty() {
            queue.todo.clear();
            self.emit(Event::Blocked {
                agency: self.agency.id,
                error,
            });
        }
    }

    async fn work(
        self: Arc<Self>,
        mut open: Option<Open>,
        mut stop: Signal,
    ) -> Option<Arc<check::Error>> {
        // Some servers accept fewer sessions than requested. Don't take a
        // file until this slot has a connection: the first can do it instead.
        if open.is_none() {
            open = tokio::select! {
                biased;
                () = stopping(&mut stop, Stop::AfterCurrent) => return None,
                result = self.connect() => match result {
                    Ok(client) => Some(client),
                    Err(e) => return Some(self.connection_error(e)),
                },
            };
        }
        while stop.borrow().is_none() {
            let Some(delivery) = self.queue.lock().unwrap().todo.pop() else {
                break;
            };
            let mut item = Item {
                job: &self,
                delivery,
                attempt: 1,
                cause: "",
                trickled: AtomicBool::new(false),
            };
            // A crash after STOR but before Done must not cause an automatic resend.
            if !item.checkpoint(Status::Unconfirmed).await {
                break;
            }
            if stop.borrow().is_some() {
                item.checkpoint(Status::Pending).await;
                break;
            }
            let started = Instant::now();
            let outcome = item.send(&mut open, &mut stop).await;
            let retire = match &outcome {
                Outcome::Failed(Failure::Connection(e) | Failure::Cleanup(_, Some(e)))
                    if open.is_none() && transient(e) =>
                {
                    Some(e.clone())
                }
                _ => None,
            };
            // After a stop, files go unsent for the user's reason, not the agency's.
            let failing = stop.borrow().is_none() && self.tally(&outcome);
            item.checkpoint(Status::from(&outcome)).await;
            item.report(State::Done {
                size: item.delivery.size,
                outcome,
                took: started.elapsed(),
                trickled: item.trickled.load(Relaxed),
            });
            if failing {
                self.emit(Event::Blocked {
                    agency: self.agency.id,
                    error: Arc::new(check::Error::Failing),
                });
            }
            if retire.is_some() {
                return retire;
            }
        }
        if let Some(open) = open {
            tokio::select! {
                () = stopping(&mut stop, Stop::Now) => (),
                () = open.quit() => (),
            }
        }
        None
    }
}

struct Item<'a> {
    job: &'a Job,
    delivery: Delivery,
    attempt: u8,
    /// Why the previous attempt failed.
    cause: &'static str,
    trickled: AtomicBool,
}

impl Item<'_> {
    fn report(&self, state: State) {
        self.job.emit(Event::File {
            agency: self.job.agency.id,
            index: self.delivery.index,
            attempt: self.attempt,
            state,
        });
    }

    async fn checkpoint(&self, status: Status) -> bool {
        let Some(recorder) = &self.job.recorder else {
            return true;
        };
        let writer = recorder.clone();
        let agency = self.job.agency.id;
        let path = self.job.files[self.delivery.index].path.clone();
        let result =
            tokio::task::spawn_blocking(move || writer.session.checkpoint(agency, &path, status))
                .await
                .unwrap_or_else(|e| Err(io::Error::other(e)));
        if let Err(error) = result {
            recorder
                .signal
                .send_modify(|s| *s = (*s).max(Some(Stop::AfterCurrent)));
            self.job.emit(Event::RecordError(error));
            return false;
        }
        true
    }

    async fn send(&mut self, open: &mut Option<Open>, stop: &mut Signal) -> Outcome {
        loop {
            self.report(State::Started);
            let outcome = self.transfer(open, stop).await;
            let Outcome::Failed(error) = outcome else {
                return outcome;
            };
            if self.attempt == ATTEMPTS || !error.retryable() {
                return Outcome::Failed(error);
            }
            if stop.borrow().is_some() {
                return Outcome::Stopped;
            }
            if !self.checkpoint(Status::Pending).await {
                return Outcome::Stopped;
            }
            let after = backoff(self.attempt);
            self.cause = error.cause();
            self.report(State::Retrying { error, after });
            tokio::select! {
                biased;
                () = stopping(stop, Stop::AfterCurrent) => return Outcome::Stopped,
                () = sleep(after) => (),
            }
            if !self.checkpoint(Status::Unconfirmed).await || stop.borrow().is_some() {
                return Outcome::Stopped;
            }
            self.attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests;
