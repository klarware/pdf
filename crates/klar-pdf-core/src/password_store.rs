//! Cross-platform OS keyring password storage for encrypted PDFs.
//!
//! Documents are keyed by their SHA-256 content hash (`pdf-sha256:<hex>`), so:
//! - Moving or renaming a PDF still auto-unlocks it.
//! - Different PDFs with the same filename never collide.
//! - Sensitive filenames are never stored in the OS credential manager.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Mutex;

use sha2::{Digest, Sha256};

use crate::error::CoreError;

const SERVICE_NAME: &str = "klar-pdf";

/// Abstraction over OS credential storage (Windows Credential Manager, Secret Service,
/// macOS Keychain, or an in-memory mock in tests).
pub trait PasswordStore: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, password: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// Compute a stable, collision-free credential key from in-memory PDF bytes.
pub fn document_key_for_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format_digest(&hasher.finalize())
}

/// Compute a stable, collision-free credential key from a PDF file's SHA-256 hash.
pub fn document_key_for_file(path: &Path) -> Result<String, CoreError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format_digest(&hasher.finalize()))
}

fn format_digest(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(digest.len() * 2 + 11);
    hex.push_str("pdf-sha256:");
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// OS-native keyring store powered by the `keyring` crate.
#[derive(Debug, Default)]
pub struct KeyringPasswordStore;

impl KeyringPasswordStore {
    pub fn new() -> Self {
        Self
    }
}

impl PasswordStore for KeyringPasswordStore {
    fn get(&self, key: &str) -> Option<String> {
        let entry = keyring::Entry::new(SERVICE_NAME, key).ok()?;
        entry.get_password().ok()
    }

    fn set(&self, key: &str, password: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(SERVICE_NAME, key).map_err(|e| e.to_string())?;
        entry.set_password(password).map_err(|e| e.to_string())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(SERVICE_NAME, key).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Thread-safe in-memory password store for unit tests.
#[derive(Debug, Default)]
pub struct MemoryPasswordStore {
    entries: Mutex<HashMap<String, String>>,
}

impl MemoryPasswordStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl PasswordStore for MemoryPasswordStore {
    fn get(&self, key: &str) -> Option<String> {
        self.entries.lock().ok()?.get(key).cloned()
    }

    fn set(&self, key: &str, password: &str) -> Result<(), String> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "password store lock poisoned".to_owned())?;
        guard.insert(key.to_owned(), password.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "password store lock poisoned".to_owned())?;
        guard.remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn document_key_hashes_file_contents_independently_of_name() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("statement-a.pdf");
        let b = dir.path().join("renamed-b.pdf");
        let c = dir.path().join("different.pdf");
        std::fs::File::create(&a)
            .unwrap()
            .write_all(b"%PDF-1.4 same")
            .unwrap();
        std::fs::File::create(&b)
            .unwrap()
            .write_all(b"%PDF-1.4 same")
            .unwrap();
        std::fs::File::create(&c)
            .unwrap()
            .write_all(b"%PDF-1.4 other")
            .unwrap();

        let ka = document_key_for_file(&a).unwrap();
        let kb = document_key_for_file(&b).unwrap();
        let kc = document_key_for_file(&c).unwrap();
        assert!(ka.starts_with("pdf-sha256:"));
        assert_eq!(ka, kb);
        assert_ne!(ka, kc);
    }

    #[test]
    fn memory_password_store_round_trips_and_deletes() {
        let store = MemoryPasswordStore::new();
        assert_eq!(store.get("k1"), None);
        store.set("k1", "secret").unwrap();
        assert_eq!(store.get("k1").as_deref(), Some("secret"));
        store.delete("k1").unwrap();
        assert_eq!(store.get("k1"), None);
    }
}
