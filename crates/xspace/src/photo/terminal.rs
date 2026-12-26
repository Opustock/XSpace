// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Terminal handling for the standalone photo command, not the raw-mode shell.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use tokio::runtime::{Builder, Runtime};

use crate::output::{self, Output};

/// The worker reads this flag directly. A blocked output pipe must not
/// delay a stop until after another file has started.
pub fn listen(stop: Arc<AtomicBool>) -> io::Result<Runtime> {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let mut ctrl_c = {
        let _entered = runtime.enter();
        crate::interrupts()?
    };
    runtime.spawn(async move {
        // Windows needs a listener for subsequent interrupts too, until
        // the writer has published or discarded the current temporary.
        while ctrl_c.recv().await.is_some() {
            stop.store(true, Ordering::Relaxed);
        }
    });
    Ok(runtime)
}

/// Wait for each line to reach stdout before advancing the review. If a
/// pipe stops draining, Ctrl+C can still finish the writer and exit the CLI.
pub fn printer(color: bool, stop: Arc<AtomicBool>) -> io::Result<impl FnMut(&Output)> {
    let (send, lines) = mpsc::channel::<Output>();
    let (printed, ack) = mpsc::channel();
    thread::Builder::new()
        .name("xspace-photo-output".into())
        .spawn(move || {
            for batch in lines {
                if printed.send(output::try_print(&batch, color)).is_err() {
                    break;
                }
            }
        })?;
    let mut closed = false;
    Ok(move |batch: &Output| {
        if closed {
            return;
        }
        if send.send(batch.clone()).is_ok() {
            loop {
                match ack.recv_timeout(Duration::from_millis(50)) {
                    Ok(Ok(())) => return,
                    Err(RecvTimeoutError::Timeout) if !stop.load(Ordering::Relaxed) => (),
                    _ => break,
                }
            }
        }
        closed = true;
        stop.store(true, Ordering::Relaxed);
    })
}

#[cfg(unix)]
fn clear_typeahead() -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let stdin = io::stdin();
    // The descriptor stays open. Flush only the terminal input queue.
    if unsafe { libc::tcflush(stdin.as_raw_fd(), libc::TCIFLUSH) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn clear_typeahead() -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Console::FlushConsoleInputBuffer;
    let stdin = io::stdin();
    // The handle belongs to stdin, which was checked to be a terminal.
    if unsafe { FlushConsoleInputBuffer(stdin.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ask(
    show: impl FnOnce(),
    stop: &AtomicBool,
    clear: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    // The review has drained. Discard early input before asking, not after
    // an immediate answer could already have arrived.
    clear()?;
    show();
    if stop.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

pub fn prompt(show: &mut dyn FnMut(), stop: &AtomicBool) -> io::Result<String> {
    ask(show, stop, clear_typeahead)?;
    let reader = thread::Builder::new()
        .name("xspace-photo-prompt".into())
        .spawn(crate::read_answer)?;
    while !reader.is_finished() {
        // A line read can restart after SIGINT. On cancellation the CLI
        // exits without starting the writer or waiting for another Enter.
        if stop.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    reader.join().map_err(|_| io::ErrorKind::Other)?
}

#[test]
fn only_input_from_before_the_question_is_discarded() {
    let stop = AtomicBool::new(false);
    let queued = std::cell::Cell::new(Some("early"));
    ask(
        || {
            assert_eq!(queued.replace(Some("immediate")), None);
        },
        &stop,
        || {
            assert_eq!(queued.take(), Some("early"));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(queued.get(), Some("immediate"));
    let result = ask(|| stop.store(true, Ordering::Relaxed), &stop, || Ok(()));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
}
