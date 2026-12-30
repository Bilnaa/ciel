//! Pairing: a short code printed by `ciel init` lets a desktop client obtain the hub token
//! without the user ever copying the secret itself.
//!
//! The code lives in `<state dir>/pairing.json` (written by `ciel init`, read by the hub at
//! startup). It is meant to be typed once on a new device, so it uses an unambiguous alphabet
//! (no I, O, 0, 1) and is compared after normalization: case, spaces and dashes are ignored.

use crate::config::Config;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Code alphabet: no I, O, 0 or 1, so a code read aloud or typed from a terminal survives.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
/// Token alphabet: URL-safe base62.
const TOKEN_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/// Characters per pair code, displayed in two groups of four.
const CODE_LEN: usize = 8;
/// Characters per hub token.
const TOKEN_LEN: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingFile {
    pub code: String,
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        out.extend_from_slice(Uuid::new_v4().as_bytes());
    }
    out.truncate(n);
    out
}

fn pick(alphabet: &[u8], n: usize) -> String {
    random_bytes(n)
        .into_iter()
        .map(|b| alphabet[(b as usize) % alphabet.len()] as char)
        .collect()
}

/// A fresh pairing code, shown as `XXXX-XXXX`.
pub fn generate_code() -> String {
    let raw = pick(CODE_ALPHABET, CODE_LEN);
    format!("{}-{}", &raw[..4], &raw[4..])
}

/// A fresh hub token (32 URL-safe characters).
pub fn generate_token() -> String {
    pick(TOKEN_ALPHABET, TOKEN_LEN)
}

/// Canonical form of a typed code: uppercase, without separators or whitespace.
pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// A code as the user should see it: `XXXX-XXXX`, whatever separator was typed.
pub fn format_code(input: &str) -> String {
    let norm = normalize_code(input);
    if norm.len() == CODE_LEN {
        format!("{}-{}", &norm[..4], &norm[4..])
    } else {
        norm
    }
}

/// Does a typed code match the configured one? Constant-time on the normalized strings.
pub fn code_matches(expected: &str, typed: &str) -> bool {
    let a = normalize_code(expected);
    let b = normalize_code(typed);
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// `pairing.json` next to config.toml (the hub's default state directory).
pub fn pairing_path() -> PathBuf {
    Config::path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default()
        .join("pairing.json")
}

/// Reads the pairing code from a pairing file; `None` when absent or blank.
pub fn read_pairing_file(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: PairingFile = serde_json::from_str(&raw).ok()?;
    let code = normalize_code(&parsed.code);
    if code.is_empty() {
        None
    } else {
        Some(code)
    }
}

/// Writes the pairing file with owner-only permissions.
pub fn write_pairing_file(path: &Path, code: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(&PairingFile {
        code: format_code(code),
    })?;
    std::fs::write(path, body).with_context(|| format!("failed to write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_unambiguous_alphabet_and_are_grouped() {
        for _ in 0..50 {
            let code = generate_code();
            assert_eq!(code.len(), 9);
            assert_eq!(&code[4..5], "-");
            let norm = normalize_code(&code);
            assert_eq!(norm.len(), CODE_LEN);
            assert!(norm.bytes().all(|b| CODE_ALPHABET.contains(&b)));
            assert_eq!(format_code(&code), code);
        }
    }

    #[test]
    fn tokens_are_url_safe_and_long_enough() {
        let token = generate_token();
        assert_eq!(token.len(), TOKEN_LEN);
        assert!(token.bytes().all(|b| TOKEN_ALPHABET.contains(&b)));
        assert_ne!(token, generate_token());
    }

    #[test]
    fn matching_ignores_case_spaces_and_dashes() {
        assert!(code_matches("abcd-efgh", "ABCD-EFGH"));
        assert!(code_matches("ABCD-EFGH", "  abcd efgh "));
        assert!(!code_matches("ABCD-EFGH", "ABCD-EFGJ"));
        assert!(!code_matches("ABCD-EFGH", "ABCD"));
        assert!(!code_matches("", ""));
    }

    #[test]
    fn pairing_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("ciel-pair-{}", Uuid::new_v4()));
        let path = dir.join("pairing.json");
        write_pairing_file(&path, "abcd-efgh").unwrap();
        assert_eq!(read_pairing_file(&path).as_deref(), Some("ABCDEFGH"));
        assert_eq!(read_pairing_file(&dir.join("absent.json")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
