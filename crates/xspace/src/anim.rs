// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The spinner for work in progress. Nothing moves while XSpace waits for
//! you.

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

const FRAMES: &[char] = &['|', '/', '-', '\\'];

/// The spinner's frame `elapsed` after it started: a new one every 100 ms.
pub fn spinner_at(elapsed: Duration) -> char {
    FRAMES[(elapsed.as_millis() / 100 % FRAMES.len() as u128) as usize]
}

/// The spinner's frame now. Busy screens are redrawn every 80 ms, so it turns
/// while work runs and stops with it.
pub fn spinner() -> char {
    static START: OnceLock<Instant> = OnceLock::new();
    spinner_at(START.get_or_init(Instant::now).elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spinner_turns_with_time() {
        let frames: Vec<char> = (0..4)
            .map(|i| spinner_at(Duration::from_millis(i * 100 + 50)))
            .collect();
        assert_eq!(frames, FRAMES);
        assert_eq!(spinner_at(Duration::from_millis(430)), FRAMES[0]);
        assert!(FRAMES.contains(&spinner()));
    }
}
