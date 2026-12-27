//! Ids that name the same thing the same way in every run: the first twelve
//! bytes, in hex, of a SHA-256 of their parts, each ended by a zero byte.

use sha2::{Digest, Sha256};

/// The hex digest of `parts`.
pub(crate) fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    parts.iter().for_each(|part| {
        hash.update(part.as_bytes());
        hash.update([0]);
    });
    let digit = |value: u8| char::from(b"0123456789abcdef"[usize::from(value)]);
    hash.finalize()[..12]
        .iter()
        .flat_map(|byte| [digit(byte >> 4), digit(byte & 15)])
        .collect()
}

/// `prefix:` and the digest of `parts`.
pub(crate) fn prefixed(prefix: &str, parts: &[&str]) -> String {
    format!("{prefix}:{}", digest(parts))
}
