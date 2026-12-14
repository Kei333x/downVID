//! Format of the cookie files encrypted at rest.
//!
//! `<domain>.dvcookies` = [`MAGIC`] (8 bytes) + version (1 byte) + current-user DPAPI blob. The
//! blob holds the Netscape text from [`crate::netscape::to_netscape`], encrypted with a constant
//! app entropy ([`ENTROPY`]): another program of the same user that uses DPAPI without this
//! entropy cannot decrypt it by accident. DPAPI includes an integrity check: a blob altered by
//! even one byte does not decrypt.
//!
//! The plaintext never touches the disk in the cookie folder: it exists only in memory and in
//! the temporary copies for yt-dlp ([`crate::lookup`]).

use std::fs;
use std::path::Path;

use crate::dpapi;
use crate::netscape::HEADER;
use crate::store::{AuthError, io_error};

/// Extension of the encrypted files.
pub const EXTENSION: &str = "dvcookies";
/// Extension of the old plaintext files, to be migrated at startup.
pub const LEGACY_EXTENSION: &str = "txt";
/// Header of the encrypted files.
const MAGIC: &[u8; 8] = b"DVCOOKIE";
/// Format version after [`MAGIC`].
const VERSION: u8 = 1;
/// Additional entropy passed to DPAPI (constant: changing it makes saved files unreadable).
const ENTROPY: &[u8] = b"downVID/cookies/dpapi/v1";

/// Encrypted file content for the Netscape text `text`.
pub(crate) fn seal(text: &str) -> Result<Vec<u8>, AuthError> {
    let blob = dpapi::protect(text.as_bytes(), ENTROPY).map_err(AuthError::Encrypt)?;
    let mut bytes = Vec::with_capacity(MAGIC.len() + 1 + blob.len());
    bytes.extend_from_slice(MAGIC);
    bytes.push(VERSION);
    bytes.extend_from_slice(&blob);
    Ok(bytes)
}

/// Netscape text contained in `bytes`, read from `path` (used only in error messages).
pub(crate) fn unseal(bytes: &[u8], path: &Path) -> Result<String, AuthError> {
    let unknown = || AuthError::UnknownFormat {
        path: path.to_path_buf(),
    };
    let blob = bytes
        .strip_prefix(MAGIC.as_slice())
        .and_then(|rest| rest.strip_prefix(&[VERSION]))
        .filter(|blob| !blob.is_empty())
        .ok_or_else(unknown)?;
    let plain = dpapi::unprotect(blob, ENTROPY).map_err(|source| AuthError::Decrypt {
        path: path.to_path_buf(),
        source,
    })?;
    match String::from_utf8(plain) {
        Ok(text) if text.starts_with(HEADER) => Ok(text),
        _ => Err(unknown()),
    }
}

/// Netscape text of the cookie file `path`: decrypted if it is a `.dvcookies` file, read as is
/// if it is an old `.txt` file not yet migrated.
pub(crate) fn read_netscape(path: &Path) -> Result<Vec<u8>, AuthError> {
    let bytes = fs::read(path).map_err(io_error("reading", path))?;
    if path.extension().and_then(|e| e.to_str()) == Some(EXTENSION) {
        unseal(&bytes, path).map(String::into_bytes)
    } else {
        Ok(bytes)
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    const TEXT: &str = "# Netscape HTTP Cookie File\n.example.com\tTRUE\t/\tTRUE\t0\tSID\tsecret\n";

    fn path() -> &'static Path {
        Path::new("C:/x/example.com.dvcookies")
    }

    #[test]
    fn round_trip_hides_names_values_and_header() {
        let bytes = seal(TEXT).unwrap();
        assert!(bytes.starts_with(b"DVCOOKIE\x01"));
        for needle in [&b"secret"[..], b"SID", b"Netscape", b"example"] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "in plaintext: {}",
                String::from_utf8_lossy(needle)
            );
        }
        assert_eq!(unseal(&bytes, path()).unwrap(), TEXT);
    }

    #[test]
    fn wrong_header_truncation_and_tampering_are_errors() {
        let bytes = seal(TEXT).unwrap();
        let unknown = |b: &[u8]| matches!(unseal(b, path()), Err(AuthError::UnknownFormat { .. }));
        assert!(unknown(b""));
        assert!(unknown(b"DVCOOK"));
        assert!(unknown(b"DVCOOKIE\x01"), "header without blob");
        assert!(unknown(TEXT.as_bytes()), "plaintext");
        let mut version = bytes.clone();
        version[8] = 2;
        assert!(unknown(&version), "unknown version");
        let mut magic = bytes.clone();
        magic[0] = b'X';
        assert!(unknown(&magic));

        let decrypt = |b: &[u8]| matches!(unseal(b, path()), Err(AuthError::Decrypt { .. }));
        assert!(decrypt(&bytes[..bytes.len() - 1]), "truncated");
        assert!(decrypt(&bytes[..20]), "truncated in the middle");
        for index in [9, 40, bytes.len() / 2, bytes.len() - 1] {
            let mut tampered = bytes.clone();
            tampered[index] ^= 0x01;
            assert!(decrypt(&tampered), "byte {index} tampered");
        }
    }

    #[test]
    fn decrypted_text_must_be_a_netscape_file() {
        let bytes = seal("not cookies").unwrap();
        assert!(matches!(
            unseal(&bytes, path()),
            Err(AuthError::UnknownFormat { .. })
        ));
    }
}
