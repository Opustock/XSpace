// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Compare the time left on this connection with starting over, including
//! the time to get another connection. A slow tail can still be worth keeping.

use std::{collections::VecDeque, time::Duration};

use tokio::time::Instant;

const WINDOW: Duration = Duration::from_secs(12);
const MARGIN: f64 = 3.0;

/// Successful transfers at one agency. Summing their times, including when
/// they overlap, gives a rate for one connection rather than the whole batch.
#[derive(Default, Clone, Copy)]
pub(super) struct Reference {
    bytes: u64,
    busy: Duration,
    login: Duration,
}

impl Reference {
    pub(super) fn connected(&mut self, took: Duration) {
        self.login = self.login.max(took);
    }

    pub(super) fn sent(&mut self, bytes: u64, took: Duration) {
        self.bytes += bytes;
        self.busy += took;
    }
}

#[derive(Default)]
pub(super) struct Window(VecDeque<(Instant, u64)>);

#[derive(Default, Debug)]
pub(super) struct Pace {
    pub bps: u64,
    pub slow: bool,
    pub restart: bool,
}

impl Window {
    pub(super) fn sample(
        &mut self,
        bytes: u64,
        size: u64,
        reference: Reference,
        delay: Duration,
    ) -> Pace {
        let now = Instant::now();
        self.0.push_back((now, bytes));
        while self.0.len() > 1 && now - self.0[1].0 >= WINDOW {
            self.0.pop_front();
        }
        let (then, start) = self.0[0];
        let elapsed = now - then;
        if elapsed.is_zero() {
            return Pace::default();
        }
        let rate = (bytes - start) as f64 / elapsed.as_secs_f64();
        let mut pace = Pace {
            bps: rate as u64,
            ..Pace::default()
        };
        if elapsed < WINDOW || reference.busy.is_zero() || bytes >= size {
            return pace;
        }
        let proven = reference.bytes as f64 / reference.busy.as_secs_f64();
        let retry = (delay + reference.login).as_secs_f64() + size as f64 / proven;
        pace.slow = rate * MARGIN < proven;
        pace.restart = (size - bytes) as f64 > MARGIN * rate * retry;
        pace
    }
}
