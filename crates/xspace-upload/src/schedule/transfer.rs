// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    io::{self, Cursor},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use tokio::{
    fs,
    io::{AsyncReadExt, Chain},
    time::{Instant, MissedTickBehavior, interval, sleep, timeout},
};

use super::{
    ATTEMPTS, Event, Failure, File, Held, Item, Job, Open, Outcome, Signal, State, Stop, backoff,
    pace::Window, stopping,
};
use crate::{
    agency::Protocol, check::Error, ftps, metadata::mp4, net::Reached, preview::Video, scan, sftp,
};

type Body = Chain<Cursor<Vec<u8>>, fs::File>;

const TICK: Duration = Duration::from_millis(250);
const SETTLE: Duration = Duration::from_secs(1);
const CLEANUP_LIMIT: Duration = Duration::from_secs(30);
/// Both clients report zero as soon as the server accepts STOR or OPEN.
/// Until then the name is not ours, even if the connection breaks.
const NOT_OPEN: u64 = u64::MAX;

impl Job {
    pub(super) async fn connect(&self) -> Result<Open, Error> {
        let login = self.target.login();
        let agency = self.agency.id;
        let started = Instant::now();
        let (open, tls) = match self.agency.protocol {
            Protocol::Ftps => {
                let roots = self.trust.tls()?;
                let client = ftps::Client::connect(&roots, &login, self.options.ftps)
                    .await
                    .map_err(Error::Ftps)?;
                let version = client.tls_version();
                (Open::Ftps(Box::new(client)), Some(version))
            }
            Protocol::Sftp => {
                let mut reached = Reached::default();
                let result = sftp::Client::open(
                    self.trust.known_hosts(),
                    &login,
                    self.options.sftp,
                    &mut reached,
                )
                .await;
                if let Some(key) = reached.host_key.filter(|k| k.learned) {
                    self.emit(Event::Learned { agency, key });
                }
                (Open::Sftp(Box::new(result.map_err(Error::Sftp)?)), None)
            }
        };
        let took = started.elapsed();
        self.queue.lock().unwrap().reference.connected(took);
        self.emit(Event::Connected { agency, took, tls });
        Ok(open)
    }
}

impl Open {
    async fn size(&mut self, name: &str) -> Result<Option<u64>, Error> {
        match self {
            Self::Ftps(c) => c.size(name).await.map_err(Error::Ftps),
            Self::Sftp(c) => c.size(name).await.map_err(Error::Sftp),
        }
    }

    fn usable(&self) -> bool {
        match self {
            Self::Ftps(c) => c.usable(),
            Self::Sftp(c) => c.usable(),
        }
    }

    async fn delete(&mut self, name: &str) -> Result<bool, Error> {
        match self {
            Self::Ftps(c) => c.delete(name).await.map_err(Error::Ftps),
            Self::Sftp(c) => c.delete(name).await.map_err(Error::Sftp),
        }
    }

    async fn store(
        &mut self,
        name: &str,
        body: Body,
        size: u64,
        bytes: &AtomicU64,
    ) -> Result<Option<bool>, Error> {
        let progress = |sent| bytes.store(sent, Relaxed);
        match self {
            Self::Ftps(c) => c
                .store(name, body, size, progress)
                .await
                .map(|s| Some(s.resumed))
                .map_err(Error::Ftps),
            Self::Sftp(c) => c
                .store(name, body, size, progress)
                .await
                .map(|_| None)
                .map_err(Error::Sftp),
        }
    }
}

/// Open afresh on each attempt. A file replaced since the preview mustn't
/// turn into a link to another file, a pipe or a directory.
async fn source(file: &File) -> Result<fs::File, Failure> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let body = options.open(&file.path).await.map_err(Failure::Source)?;
    let meta = body.metadata().await.map_err(Failure::Source)?;
    #[cfg(unix)]
    let identity = Some(crate::scan::identity(&meta));
    #[cfg(windows)]
    let identity = crate::scan::identity(&body, &meta);
    if !meta.is_file() || meta.len() != file.size || identity.is_none() || identity != file.identity
    {
        return Err(Failure::Changed);
    }
    Ok(body)
}

/// Build at most one prefix per active worker. The same handle must supply
/// the media, including EOF: a length-limited reader would hide a growing file.
async fn body(file: &File, video: Option<&Arc<Video>>) -> Result<Body, Failure> {
    let input = source(file).await?;
    let Some(video) = video else {
        return Ok(Cursor::new(Vec::new()).chain(input));
    };
    let mut input = input.into_std().await;
    let video = Arc::clone(video);
    let (size, identity) = (file.size, file.identity);
    tokio::task::spawn_blocking(move || {
        let prefix = mp4::prepare(&mut input, size, &video.row).map_err(|error| match error {
            mp4::Error::Read(kind) => Failure::Source(kind.into()),
            _ => Failure::Changed,
        })?;
        let (len, id) = scan::details(&input).map_err(Failure::Source)?;
        if len != size
            || Some(id) != identity
            || prefix.source_sha256 != video.source_sha256
            || prefix.size != video.size
        {
            return Err(Failure::Changed);
        }
        Ok(Cursor::new(prefix.bytes).chain(fs::File::from_std(input)))
    })
    .await
    .map_err(|e| Failure::Source(io::Error::other(e)))?
}

impl Item<'_> {
    async fn prepare(&self, open: &mut Option<Open>, name: &str) -> Result<Body, Failure> {
        let body = body(
            &self.job.files[self.delivery.index],
            self.delivery.video.as_ref(),
        )
        .await?;
        if matches!(open, Some(Open::Sftp(c)) if !c.usable()) {
            *open = None;
        }
        let client = match open {
            Some(client) => client,
            None => {
                let connected = self
                    .job
                    .connect()
                    .await
                    .map_err(|e| Failure::Connection(self.job.connection_error(e)))?;
                open.insert(connected)
            }
        };
        // STOR can overwrite an earlier upload. Also check on retries, in
        // case the old connection published its file late.
        match client.size(name).await {
            Ok(None) => Ok(body),
            // On a retry the name may hold what an earlier attempt left.
            Ok(seen @ Some(_)) if self.attempt > 1 => {
                let held = Held {
                    cause: self.cause,
                    found: found(seen, self.delivery.size),
                };
                Err(Failure::Cleanup(held, None))
            }
            Ok(Some(_)) => Err(Failure::Exists),
            Err(error) => {
                *open = None;
                Err(Failure::Connection(Arc::new(error)))
            }
        }
    }

    pub(super) async fn transfer(&self, open: &mut Option<Open>, stop: &mut Signal) -> Outcome {
        let file = &self.job.files[self.delivery.index];
        let size = self.delivery.size;
        let leaf = file.name.as_deref().unwrap();
        let name = match self.job.agency.folder(file.kind) {
            // Relative to the login folder, which needn't be the SFTP root.
            "/" => leaf.to_owned(),
            folder => format!("{folder}/{leaf}"),
        };
        let started = Instant::now();
        let body = tokio::select! {
            biased;
            () = stopping(stop, Stop::Now) => return Outcome::Stopped,
            result = self.prepare(open, &name) => match result {
                Ok(body) => body,
                Err(error) => return Outcome::Failed(error),
            }
        };
        let bytes = AtomicU64::new(NOT_OPEN);
        let outcome = self
            .monitor(open.as_mut().unwrap(), &name, body, &bytes, stop)
            .await;
        if matches!(outcome, Outcome::Sent { .. }) {
            self.job
                .queue
                .lock()
                .unwrap()
                .reference
                .sent(size, started.elapsed());
            return outcome;
        }
        let sent = bytes.into_inner();
        if sent == NOT_OPEN {
            // Both clients mark a session unusable from STOR or OPEN until its
            // final reply. A usable one never sent the command or was refused:
            // nothing to clean up, except after 425 or 426.
            let usable = open.as_ref().unwrap().usable();
            if refused(&outcome) || (usable && !data_refused(&outcome)) {
                if !usable {
                    *open = None;
                }
                return outcome;
            }
        }
        // Anything else may have created the file before the transfer began,
        // so check for it as after a cut.
        let mut old = open.take().unwrap();
        // A stop after the last progress report is not a lost final reply:
        // the client might not even have sent CLOSE. Never claim success.
        let lost = lost_reply(&outcome);
        let uncertain = lost || (sent == size && matches!(outcome, Outcome::Stopped));
        // Even an immediate stop must wait for cleanup, but not indefinitely.
        let repair = async {
            if sent < size
                && interrupted(&outcome)
                && let Open::Ftps(client) = &mut old
            {
                client
                    .wait_for_abort()
                    .await
                    .map_err(|e| Arc::new(Error::Ftps(e)))?;
            }
            drop(old);
            self.recover(open, &name, size, uncertain).await
        };
        let mut held = Held {
            cause: match &outcome {
                Outcome::Failed(error) => error.cause(),
                _ => "stopped",
            },
            found: "unknown",
        };
        let remote = match timeout(CLEANUP_LIMIT, repair).await {
            Err(_) => return Outcome::Failed(Failure::Cleanup(held, None)),
            Ok(Err(e)) => return Outcome::Failed(Failure::Cleanup(held, Some(e))),
            Ok(Ok((remote, seen))) => {
                held.found = found(seen, size);
                remote
            }
        };
        match remote {
            Remote::Whole if sent == size && lost => Outcome::Sent {
                resumed: None,
                by_size: true,
            },
            Remote::Whole | Remote::Unconfirmed => Outcome::Failed(Failure::Unconfirmed(held)),
            Remote::Unsafe => Outcome::Failed(Failure::Cleanup(held, None)),
            // AWS can store the part it received long after a cut, even over
            // a complete retry. Only a part seen and removed is settled.
            Remote::Absent if self.job.agency.protocol == Protocol::Sftp => {
                Outcome::Failed(Failure::Cleanup(held, None))
            }
            Remote::Removed | Remote::Absent => outcome,
        }
    }

    async fn monitor(
        &self,
        client: &mut Open,
        name: &str,
        body: Body,
        bytes: &AtomicU64,
        stop: &mut Signal,
    ) -> Outcome {
        let size = self.delivery.size;
        let store = client.store(name, body, size, bytes);
        tokio::pin!(store);
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut window = Window::default();
        loop {
            tokio::select! {
                biased;
                () = stopping(stop, Stop::Now) => return Outcome::Stopped,
                result = &mut store => return match result {
                    Ok(resumed) => Outcome::Sent { resumed, by_size: false },
                    Err(error) => Outcome::Failed(Failure::Connection(Arc::new(error))),
                },
                _ = tick.tick() => {
                    let sent = bytes.load(Relaxed);
                    if sent == NOT_OPEN {
                        continue;
                    }
                    let reference = self.job.queue.lock().unwrap().reference;
                    let pace = window.sample(sent, size, reference, backoff(self.attempt) + SETTLE);
                    if pace.restart {
                        self.trickled.store(true, Relaxed);
                    }
                    self.report(State::Progress { bytes: sent, bps: pace.bps, slow: pace.slow });
                    if pace.restart
                        && self.job.options.restart_slow
                        && self.attempt < ATTEMPTS
                        && stop.borrow().is_none()
                    {
                        return Outcome::Failed(Failure::Trickle);
                    }
                }
            }
        }
    }

    /// AWS can publish a partial file asynchronously after disconnection.
    /// Give it time to appear, never delete a full or larger file, and check
    /// the result even when the server says the delete succeeded. Also returns
    /// the size last seen before any delete.
    async fn recover(
        &self,
        open: &mut Option<Open>,
        name: &str,
        size: u64,
        uncertain: bool,
    ) -> Result<(Remote, Option<u64>), Arc<Error>> {
        let mut fresh = self
            .job
            .reconnect()
            .await
            .map_err(|e| self.job.connection_error(e))?;
        let mut seen = fresh.size(name).await?;
        if seen.is_none() {
            sleep(SETTLE).await;
            seen = fresh.size(name).await?;
        }
        // Writes already in the server's queue can still be reaching the
        // file. Don't remove it while it is growing.
        let state = loop {
            match seen {
                Some(n) if n == size => break Remote::Whole,
                // After a lost final reply the agency may have moved a whole
                // upload away. Even a shorter file could be a replacement.
                _ if uncertain => break Remote::Unconfirmed,
                None => break Remote::Absent,
                Some(n) if n > size => break Remote::Unsafe,
                Some(n) => {
                    sleep(SETTLE).await;
                    seen = fresh.size(name).await?;
                    if seen == Some(n) {
                        // Shutterstock refuses some deletes with 450. The
                        // partial stays, but the connection can go on.
                        let deleted = match fresh.delete(name).await {
                            Err(Error::Ftps(ftps::Error::Refused(_)))
                            | Err(Error::Sftp(sftp::Error::Refused(_))) => false,
                            result => result?,
                        };
                        if fresh.size(name).await?.is_some() || !deleted {
                            break Remote::Unsafe;
                        }
                        break Remote::Removed;
                    }
                }
            }
        };
        *open = Some(fresh);
        Ok((state, seen))
    }
}

enum Remote {
    Whole,
    Unconfirmed,
    Absent,
    Removed,
    Unsafe,
}

fn found(seen: Option<u64>, size: u64) -> &'static str {
    match seen {
        None => "absent",
        Some(n) if n < size => "partial",
        Some(n) if n == size => "whole",
        Some(_) => "other",
    }
}

fn interrupted(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::Stopped | Outcome::Failed(Failure::Trickle) => true,
        Outcome::Failed(Failure::Connection(e)) => matches!(
            e.as_ref(),
            Error::Ftps(ftps::Error::Stalled | ftps::Error::Source(_) | ftps::Error::Changed)
        ),
        _ => false,
    }
}

/// The server refused STOR or OPEN outright, which leaves nothing behind.
fn refused(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::Failed(Failure::Connection(e)) => match e.as_ref() {
            Error::Ftps(ftps::Error::Refused(reply)) => !matches!(reply.code, 425 | 426),
            Error::Sftp(sftp::Error::Refused(_)) => true,
            _ => false,
        },
        _ => false,
    }
}

/// After 425 or 426 the data connection failed instead: the file may exist,
/// and at Shutterstock a 425 clears on a new connection.
fn data_refused(outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Failed(Failure::Connection(e))
            if matches!(e.as_ref(), Error::Ftps(ftps::Error::Refused(r)) if matches!(r.code, 425 | 426))
    )
}

fn lost_reply(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::Failed(Failure::Connection(e)) => matches!(
            e.as_ref(),
            Error::Ftps(ftps::Error::Unconfirmed(_)) | Error::Sftp(sftp::Error::Unconfirmed(_))
        ),
        _ => false,
    }
}
