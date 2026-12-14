//! Current-user DPAPI: `CryptProtectData` / `CryptUnprotectData`.
//!
//! With [`crate::acl`], the only module of the crate that uses `unsafe` (the workspace has
//! `unsafe_code = "deny"`). Rules:
//! - always `CRYPTPROTECT_UI_FORBIDDEN`, never `CRYPTPROTECT_LOCAL_MACHINE`: only the same
//!   Windows user on the same PC can decrypt;
//! - buffers returned by Windows live in a [`LocalBlob`], which zeroes and frees them with
//!   `LocalFree` on drop, so on every path (including errors and panics).
#![allow(unsafe_code)]

use std::io;

#[cfg(windows)]
use windows::Win32::Foundation::{HLOCAL, LocalFree};
#[cfg(windows)]
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
#[cfg(windows)]
use windows::core::PCWSTR;

/// Encrypts `plain` for the current user with the additional entropy `entropy`.
#[cfg(windows)]
pub(crate) fn protect(plain: &[u8], entropy: &[u8]) -> io::Result<Vec<u8>> {
    let input = borrowed_blob(plain)?;
    let entropy = borrowed_blob(entropy)?;
    let mut output = LocalBlob::empty();
    // SAFETY: `input` and `entropy` point to slices valid for the whole call (DPAPI only reads
    // them, despite the `*mut` in the struct); description, reserved and prompt are null, which
    // the API allows; `output.0` is a writable struct that Windows fills with a buffer allocated
    // with `LocalAlloc`, which `output` then owns.
    unsafe {
        CryptProtectData(
            &raw const input,
            PCWSTR::null(),
            Some(&raw const entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output.0,
        )
    }?;
    Ok(output.as_slice().to_vec())
}

/// Decrypts a blob made by [`protect`]. Fails if the blob belongs to another user or PC, was
/// tampered with, or the entropy does not match.
#[cfg(windows)]
pub(crate) fn unprotect(blob: &[u8], entropy: &[u8]) -> io::Result<Vec<u8>> {
    let input = borrowed_blob(blob)?;
    let entropy = borrowed_blob(entropy)?;
    let mut output = LocalBlob::empty();
    // SAFETY: as in `protect`; `ppszdatadescr` is null (the description is not needed), so
    // Windows allocates nothing besides `output`.
    unsafe {
        CryptUnprotectData(
            &raw const input,
            None,
            Some(&raw const entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output.0,
        )
    }?;
    Ok(output.as_slice().to_vec())
}

#[cfg(not(windows))]
pub(crate) fn protect(_plain: &[u8], _entropy: &[u8]) -> io::Result<Vec<u8>> {
    Err(unsupported())
}

#[cfg(not(windows))]
pub(crate) fn unprotect(_blob: &[u8], _entropy: &[u8]) -> io::Result<Vec<u8>> {
    Err(unsupported())
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "DPAPI is only available on Windows",
    )
}

/// Input struct that borrows `data` (DPAPI does not modify it).
#[cfg(windows)]
fn borrowed_blob(data: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).map_err(io::Error::other)?,
        pbData: data.as_ptr().cast_mut(),
    })
}

/// Output buffer allocated by DPAPI; zeroed and freed with `LocalFree` on drop.
#[cfg(windows)]
struct LocalBlob(CRYPT_INTEGER_BLOB);

#[cfg(windows)]
impl LocalBlob {
    fn empty() -> Self {
        Self(CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        })
    }

    fn as_slice(&self) -> &[u8] {
        if self.0.pbData.is_null() || self.0.cbData == 0 {
            return &[];
        }
        // SAFETY: after a successful call `pbData` points to `cbData` initialized bytes,
        // owned by `self` until drop; the returned borrow does not outlive `self`.
        unsafe { std::slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) }
    }
}

#[cfg(windows)]
impl Drop for LocalBlob {
    fn drop(&mut self) {
        if self.0.pbData.is_null() {
            return;
        }
        // SAFETY: `pbData` points to `cbData` writable bytes allocated by DPAPI and not yet
        // freed; the zeroing stays within the buffer.
        unsafe { std::ptr::write_bytes(self.0.pbData, 0, self.0.cbData as usize) };
        // SAFETY: the buffer was allocated with `LocalAlloc` by DPAPI (contract of
        // `CryptProtectData`/`CryptUnprotectData`) and is freed only once: the pointer is
        // nulled right after.
        unsafe { LocalFree(Some(HLOCAL(self.0.pbData.cast()))) };
        self.0.pbData = std::ptr::null_mut();
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    const ENTROPY: &[u8] = b"test entropy";

    #[test]
    fn round_trip_and_wrong_entropy() {
        let blob = protect(b"secret text", ENTROPY).unwrap();
        assert!(!blob.windows(6).any(|w| w == b"secret"));
        assert_eq!(unprotect(&blob, ENTROPY).unwrap(), b"secret text");
        assert!(unprotect(&blob, b"other").is_err());
        assert!(unprotect(&blob, &[]).is_err());
    }

    #[test]
    fn empty_and_garbage_inputs_fail_without_panicking() {
        assert!(unprotect(&[], ENTROPY).is_err());
        assert!(unprotect(b"not a blob", ENTROPY).is_err());
        let empty = protect(&[], ENTROPY).unwrap();
        assert_eq!(unprotect(&empty, ENTROPY).unwrap(), b"");
    }
}
