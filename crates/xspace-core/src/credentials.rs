// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The system's credential store, where agency passwords will live: Keychain on
//! macOS, Credential Manager on Windows, Secret Service on Linux.

/// The service name XSpace's entries are stored under.
pub const SERVICE: &str = "xspace";

pub fn store_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Keychain"
    } else if cfg!(windows) {
        "Credential Manager"
    } else {
        "Secret Service"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StoreState {
    Available,
    Unavailable(String),
}

/// Asks the store for an entry that is never created: "no such entry" means the
/// store answers. Nothing is written, and no password is read.
pub fn probe() -> StoreState {
    match keyring::Entry::new(SERVICE, "xspace-doctor-probe") {
        Err(err) => StoreState::Unavailable(err.to_string()),
        Ok(entry) => match entry.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => StoreState::Available,
            Err(err) => StoreState::Unavailable(err.to_string()),
        },
    }
}
