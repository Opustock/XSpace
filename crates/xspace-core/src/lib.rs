// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The parts of XSpace that every tool shares: where its files live, its
//! settings, its messages in English and Indonesian, its log, and the system's
//! credential store.

pub mod config;
pub mod credentials;
pub mod i18n;
pub mod log;
pub mod paths;
pub mod time;

/// XSpace's version, as Cargo.toml gives it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The copyright line every Appropriate Legal Notice shows. NOTICE.md, term 1,
/// asks that it stays as written, so it isn't translated.
pub const COPYRIGHT: &str = "Copyright © 2026 Debi Kurnia";

/// Where the license and its additional terms can be read.
pub const LICENSE_URL: &str = "https://github.com/Opustock/XSpace/blob/main/LICENSE";
pub const NOTICE_URL: &str = "https://github.com/Opustock/XSpace/blob/main/NOTICE.md";
pub const TRADEMARKS_URL: &str = "https://github.com/Opustock/XSpace/blob/main/TRADEMARKS.md";
