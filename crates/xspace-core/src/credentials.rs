// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Where agency passwords live: the system's credential store (Keychain on
//! macOS, Credential Manager on Windows, Secret Service on Linux), or memory
//! for one session when the system has none. Passwords are never written to a
//! file, a log or the screen.

use std::{cell::RefCell, collections::HashMap};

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

/// The name a password is kept under: the agency and the username, as one
/// account may be replaced by another without the first being forgotten.
pub fn account_key(agency: &str, username: &str) -> String {
    format!("{agency}:{username}")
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

/// A place for passwords. Errors are the store's own message, without the password.
pub trait Store {
    /// The password, or None when there isn't one.
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, password: &str) -> Result<(), String>;
    /// Removes the password. Removing one that isn't there is fine.
    fn delete(&self, key: &str) -> Result<(), String>;
    /// Whether a password is kept, found without opening it where the store
    /// allows.
    fn has(&self, key: &str) -> Result<bool, String> {
        self.get(key).map(|password| password.is_some())
    }
}

/// The system's credential store.
pub struct SystemStore;

impl Store for SystemStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(SERVICE, key).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, key: &str, password: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(SERVICE, key).map_err(|e| e.to_string())?;
        entry.set_password(password).map_err(|e| e.to_string())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        // A store that isn't there holds nothing to remove.
        let entry = match keyring::Entry::new(SERVICE, key) {
            Ok(entry) => entry,
            Err(keyring::Error::NoDefaultStore) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    // The Keychain asks before an XSpace without a Developer ID opens a
    // password, again after every update. Finding the item by its attributes
    // doesn't ask.
    #[cfg(target_os = "macos")]
    fn has(&self, key: &str) -> Result<bool, String> {
        keyring::Entry::store_status()
            .as_ref()
            .map_err(|e| e.to_string())?;
        let spec = HashMap::from([("service", SERVICE), ("user", key)]);
        keyring_core::Entry::search(&spec)
            .map(|found| !found.is_empty())
            .map_err(|e| e.to_string())
    }
}

/// Passwords kept in memory: for a session on a system without a credential
/// store, and for tests, which must never touch the real one.
#[derive(Default)]
pub struct MemoryStore {
    passwords: RefCell<HashMap<String, String>>,
}

impl Store for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.passwords.borrow().get(key).cloned())
    }

    fn set(&self, key: &str, password: &str) -> Result<(), String> {
        self.passwords
            .borrow_mut()
            .insert(key.to_string(), password.to_string());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.passwords.borrow_mut().remove(key);
        Ok(())
    }
}

/// A store that isn't there, as on Linux without Secret Service: it keeps
/// nothing, so removing from it succeeds.
pub struct NoStore(pub String);

impl Store for NoStore {
    fn get(&self, _: &str) -> Result<Option<String>, String> {
        Err(self.0.clone())
    }

    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        Err(self.0.clone())
    }

    fn delete(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `has` searches through keyring-core's default store, which keyring sets
    // up. With two copies of keyring-core, it would never be set. Building the
    // store doesn't reach the Keychain.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_password_lookup_shares_keyrings_store() {
        assert!(keyring::Entry::store_status().is_ok());
        assert!(keyring_core::get_default_store().is_some());
    }

    #[test]
    fn a_memory_store_keeps_and_forgets() {
        let store = MemoryStore::default();
        let key = account_key("vecteezy", "someone");
        assert_eq!(key, "vecteezy:someone");
        assert_eq!(store.get(&key), Ok(None));
        store.set(&key, "secret").unwrap();
        assert_eq!(store.get(&key), Ok(Some("secret".into())));
        store.delete(&key).unwrap();
        store.delete(&key).unwrap();
        assert_eq!(store.get(&key), Ok(None));
    }
}
