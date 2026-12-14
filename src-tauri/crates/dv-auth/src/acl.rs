//! Permissions of folders holding login data.
//!
//! [`restrict_to_current_user`] sets a **protected** DACL on the folder (no entries inherited
//! from the parent) with full access only for the current user and `SYSTEM`, inheritable by
//! files and subfolders, and propagates it to existing children (`TreeSetNamedSecurityInfoW`
//! with `TREE_SEC_INFO_RESET`: children lose their explicit entries and receive only inherited
//! ones). No external process (`icacls`).
//!
//! [`restrict_file_to_current_user`] does the same on a single file, with non-inheritable
//! entries and without touching the folder: used by the plaintext cookie copies for yt-dlp.
//!
//! With [`crate::dpapi`], the only module of the crate that uses `unsafe`.
#![allow(unsafe_code)]

use std::io;
use std::path::Path;

/// Applies the "current user and `SYSTEM` only" DACL to `dir` and all its contents.
/// If the folder already has exactly that protected DACL, nothing is touched (startup does not
/// walk a `WebView2` profile with thousands of files every time). Returns `true` if it changed
/// the permissions.
#[cfg(windows)]
pub fn restrict_to_current_user(dir: &Path) -> io::Result<bool> {
    win::restrict(dir)
}

#[cfg(not(windows))]
pub fn restrict_to_current_user(_dir: &Path) -> io::Result<bool> {
    Err(unsupported())
}

/// Sets on the single file `file` a protected DACL with only the current user and `SYSTEM`
/// (full access, non-inheritable entries). The containing folder does not change: this is for
/// the plaintext cookie copies, which live in folders shared with other files.
#[cfg(windows)]
pub fn restrict_file_to_current_user(file: &Path) -> io::Result<()> {
    win::restrict_file(file)
}

#[cfg(not(windows))]
pub fn restrict_file_to_current_user(_file: &Path) -> io::Result<()> {
    Err(unsupported())
}

/// True if `file` has exactly the DACL set by [`restrict_file_to_current_user`].
#[cfg(windows)]
pub fn is_private_file(file: &Path) -> io::Result<bool> {
    win::is_private_file(file)
}

#[cfg(not(windows))]
pub fn is_private_file(_file: &Path) -> io::Result<bool> {
    Err(unsupported())
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "NTFS permissions are only available on Windows",
    )
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;

    use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, ProgressInvokeNever, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        TREE_SEC_INFO_RESET, TreeSetNamedSecurityInfoW,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_FLAGS, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx,
        CONTAINER_INHERIT_ACE, CreateWellKnownSid, DACL_SECURITY_INFORMATION, GetAce, GetLengthSid,
        GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl, NO_INHERITANCE,
        OBJECT_INHERIT_ACE, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SE_DACL_PROTECTED, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
        WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{Owned, PCWSTR};

    /// Type of "access allowed" entries (`ACCESS_ALLOWED_ACE_TYPE`).
    const ACCESS_ALLOWED: u8 = 0;
    /// Inheritance flags of the entries applied to the folder
    /// (`OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE`, in the `AceFlags` byte of the header).
    const INHERIT_FLAGS: u8 = 0x01 | 0x02;

    /// A DACL entry, copied out of Windows memory.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct Ace {
        pub kind: u8,
        pub flags: u8,
        pub mask: u32,
        /// SID in binary form.
        pub sid: Vec<u8>,
    }

    /// DACL of a file or folder.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) struct Dacl {
        /// `SE_DACL_PROTECTED`: no inheritance from the parent.
        pub protected: bool,
        pub aces: Vec<Ace>,
    }

    /// SID in an aligned buffer (SIDs contain `u32`).
    pub(crate) struct Sid {
        buf: Vec<u64>,
        /// Byte offset of the SID inside `buf` (not zero for `TOKEN_USER`).
        offset: usize,
    }

    impl Sid {
        fn psid(&self) -> PSID {
            // The pointer stays inside `buf` (offset computed by Windows itself).
            PSID(
                self.buf
                    .as_ptr()
                    .cast::<u8>()
                    .wrapping_add(self.offset)
                    .cast_mut()
                    .cast(),
            )
        }

        pub(crate) fn bytes(&self) -> Vec<u8> {
            // SAFETY: `buf` holds a valid SID written by Windows at offset `offset`.
            unsafe { sid_bytes(self.psid()) }
        }
    }

    /// SID of the process user.
    pub(crate) fn current_user_sid() -> io::Result<Sid> {
        let mut token = HANDLE::default();
        // SAFETY: the `GetCurrentProcess` pseudo-handle is always valid; `token` is a writable
        // local variable.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }?;
        // SAFETY: `token` is a freshly opened handle that we solely own; `Owned` closes it
        // exactly once, on drop, on every path.
        let token = unsafe { Owned::new(token) };
        let mut needed = 0u32;
        // SAFETY: length-only query (null buffer, length 0): the `ERROR_INSUFFICIENT_BUFFER`
        // error is expected and ignored; only `needed` matters.
        let _ = unsafe { GetTokenInformation(*token, TokenUser, None, 0, &raw mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
        let len = u32::try_from(buf.len() * size_of::<u64>()).map_err(io::Error::other)?;
        // SAFETY: `buf` is writable for `len` bytes and 8-aligned (enough for `TOKEN_USER`);
        // it lives for the whole call.
        unsafe {
            GetTokenInformation(
                *token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                len,
                &raw mut needed,
            )
        }?;
        // SAFETY: Windows wrote a valid `TOKEN_USER` at the start of `buf`; its SID points
        // inside `buf` itself, which does not move (the `Vec` is no longer modified).
        let sid_ptr = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid.0 };
        let offset = (sid_ptr as usize)
            .checked_sub(buf.as_ptr() as usize)
            .filter(|offset| *offset < buf.len() * size_of::<u64>())
            .ok_or_else(|| io::Error::other("user SID outside the token buffer"))?;
        Ok(Sid { buf, offset })
    }

    /// SID of `SYSTEM` (`S-1-5-18`).
    pub(crate) fn system_sid() -> io::Result<Sid> {
        let mut buf = vec![0u64; (SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<u64>())];
        let mut size = u32::try_from(buf.len() * size_of::<u64>()).map_err(io::Error::other)?;
        // SAFETY: `buf` is writable for `size` bytes (≥ `SECURITY_MAX_SID_SIZE`) and lives for
        // the whole call; no domain is needed for a local SID.
        unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                None,
                Some(PSID(buf.as_mut_ptr().cast())),
                &raw mut size,
            )
        }?;
        Ok(Sid { buf, offset: 0 })
    }

    /// Copies the bytes of a SID.
    ///
    /// # Safety
    /// `sid` must point to a valid SID that stays alive during the call.
    unsafe fn sid_bytes(sid: PSID) -> Vec<u8> {
        // SAFETY: guaranteed by the caller; `GetLengthSid` gives the exact length of the SID.
        unsafe {
            let len = GetLengthSid(sid) as usize;
            std::slice::from_raw_parts(sid.0.cast::<u8>(), len).to_vec()
        }
    }

    /// The two entries expected on a protected object, with inheritance flags `flags`.
    fn expected_aces(user: &Sid, system: &Sid, flags: u8) -> Vec<Ace> {
        [user, system]
            .into_iter()
            .map(|sid| Ace {
                kind: ACCESS_ALLOWED,
                flags,
                mask: FILE_ALL_ACCESS.0,
                sid: sid.bytes(),
            })
            .collect()
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// ACL with full access for `sids`, with inheritance flags `flags`. The returned buffer
    /// holds the ACL (4-aligned).
    fn build_acl(sids: [&Sid; 2], flags: ACE_FLAGS) -> io::Result<Vec<u32>> {
        let mut size = size_of::<ACL>();
        for sid in sids {
            // Each entry: fixed struct without the `SidStart` field, plus the SID.
            size += size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>() + sid.bytes().len();
        }
        let mut acl = vec![0u32; size.div_ceil(size_of::<u32>())];
        let acl_len = u32::try_from(acl.len() * size_of::<u32>()).map_err(io::Error::other)?;
        let pacl: *mut ACL = acl.as_mut_ptr().cast();
        // SAFETY: `acl` is 4-aligned and writable for `acl_len` bytes, computed to hold the
        // header and the two entries.
        unsafe { InitializeAcl(pacl, acl_len, ACL_REVISION) }?;
        for sid in sids {
            // SAFETY: `pacl` is an initialized ACL with enough space; the SID is valid and
            // lives in `sid` for the whole call (it is copied into the entry).
            unsafe {
                AddAccessAllowedAceEx(pacl, ACL_REVISION, flags, FILE_ALL_ACCESS.0, sid.psid())
            }?;
        }
        Ok(acl)
    }

    /// Protected DACL with only the current user and `SYSTEM`, non-inheritable entries, on the
    /// single file `file` (the containing folder does not change).
    pub(super) fn restrict_file(file: &Path) -> io::Result<()> {
        let user = current_user_sid()?;
        let system = system_sid()?;
        let acl = build_acl([&user, &system], NO_INHERITANCE)?;
        let path = wide(file);
        // SAFETY: `path` is zero-terminated and lives for the whole call; `acl` holds a valid
        // ACL built by `build_acl`, alive until the end of the function; owner, group and SACL
        // are not changed (null).
        unsafe {
            SetNamedSecurityInfoW(
                PCWSTR(path.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl.as_ptr().cast::<ACL>()),
                None,
            )
        }
        .ok()?;
        Ok(())
    }

    /// True if `file` has a protected DACL with only the current user and `SYSTEM`, full access
    /// and non-inheritable entries (as left by [`restrict_file`]).
    pub(super) fn is_private_file(file: &Path) -> io::Result<bool> {
        let expected = Dacl {
            protected: true,
            aces: expected_aces(&current_user_sid()?, &system_sid()?, 0),
        };
        Ok(read_dacl(file)? == expected)
    }

    pub(super) fn restrict(dir: &Path) -> io::Result<bool> {
        let user = current_user_sid()?;
        let system = system_sid()?;
        let expected = Dacl {
            protected: true,
            aces: expected_aces(&user, &system, INHERIT_FLAGS),
        };
        if read_dacl(dir)? == expected {
            return Ok(false);
        }
        let acl = build_acl([&user, &system], OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE)?;
        let pacl: *const ACL = acl.as_ptr().cast();
        let path = wide(dir);
        // SAFETY: `path` is zero-terminated and lives for the whole call; `pacl` is a valid
        // ACL; owner, group and SACL are not changed (null); no progress callback
        // (`ProgressInvokeNever`).
        unsafe {
            TreeSetNamedSecurityInfoW(
                PCWSTR(path.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(pacl),
                None,
                TREE_SEC_INFO_RESET,
                None,
                ProgressInvokeNever,
                None,
            )
        }
        .ok()?;
        Ok(true)
    }

    /// Security descriptor allocated by Windows, freed with `LocalFree` on drop.
    struct LocalDescriptor(PSECURITY_DESCRIPTOR);

    impl Drop for LocalDescriptor {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: the descriptor was allocated by `GetNamedSecurityInfoW` with
                // `LocalAlloc` and is freed only once.
                unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
            }
        }
    }

    /// Reads the DACL of `path` (file or folder).
    pub(crate) fn read_dacl(path: &Path) -> io::Result<Dacl> {
        let wide = wide(path);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = LocalDescriptor(PSECURITY_DESCRIPTOR(std::ptr::null_mut()));
        // SAFETY: `wide` is zero-terminated; `dacl` and `descriptor.0` are writable local
        // variables; Windows allocates the descriptor (freed by `LocalDescriptor`) and makes
        // `dacl` point inside it.
        unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&raw mut dacl),
                None,
                &raw mut descriptor.0,
            )
        }
        .ok()?;
        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: `descriptor.0` is a valid descriptor until `descriptor` is dropped.
        unsafe { GetSecurityDescriptorControl(descriptor.0, &raw mut control, &raw mut revision) }?;
        let protected = control & SE_DACL_PROTECTED.0 != 0;
        if dacl.is_null() {
            // Null DACL: everyone has access. No entries to list.
            return Ok(Dacl {
                protected,
                aces: Vec::new(),
            });
        }
        // SAFETY: `dacl` points to a valid ACL inside the descriptor, alive until the end of the
        // function.
        let count = unsafe { (*dacl).AceCount };
        let mut aces = Vec::with_capacity(usize::from(count));
        for index in 0..u32::from(count) {
            let mut ace: *mut c_void = std::ptr::null_mut();
            // SAFETY: `index` < `AceCount`; `ace` is a writable local variable.
            unsafe { GetAce(dacl, index, &raw mut ace) }?;
            // SAFETY: every entry starts with a valid `ACE_HEADER`.
            let header = unsafe { *ace.cast::<ACE_HEADER>() };
            let entry = if header.AceType == ACCESS_ALLOWED || header.AceType == 1 {
                // Types 0 (allowed) and 1 (denied): same structure, SID from `SidStart`.
                let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
                // SAFETY: for these two types the entry has the shape of `ACCESS_ALLOWED_ACE`, with
                // the SID starting at `SidStart` and continuing inside the entry itself.
                let (mask, sid) =
                    unsafe { ((*allowed).Mask, PSID((&raw mut (*allowed).SidStart).cast())) };
                Ace {
                    kind: header.AceType,
                    flags: header.AceFlags,
                    mask,
                    // SAFETY: `sid` points to the SID inside the entry, alive until the end of the
                    // function.
                    sid: unsafe { sid_bytes(sid) },
                }
            } else {
                // Other types (object, audit, …): only their presence matters, not the content.
                Ace {
                    kind: header.AceType,
                    flags: header.AceFlags,
                    mask: 0,
                    sid: Vec::new(),
                }
            };
            aces.push(entry);
        }
        Ok(Dacl { protected, aces })
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used, reason = "test")]
    mod tests {
        use super::*;
        use windows::Win32::Security::INHERITED_ACE;

        fn temp_dir(name: &str) -> std::path::PathBuf {
            let dir =
                std::env::temp_dir().join(format!("dv-auth-acl-{name}-{}", uuid::Uuid::now_v7()));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn sids(dacl: &Dacl) -> Vec<Vec<u8>> {
            dacl.aces.iter().map(|a| a.sid.clone()).collect()
        }

        #[test]
        fn folder_gets_a_protected_dacl_for_user_and_system_only() {
            let dir = temp_dir("restrict");
            let old_file = dir.join("old.txt");
            let old_sub = dir.join("old_dir");
            std::fs::write(&old_file, "x").unwrap();
            std::fs::create_dir(&old_sub).unwrap();
            std::fs::write(old_sub.join("inside.txt"), "x").unwrap();
            let before = read_dacl(&dir).unwrap();
            assert!(!before.protected, "the test folder inherits from %TEMP%");

            assert!(super::super::restrict_to_current_user(&dir).unwrap());

            let user = current_user_sid().unwrap().bytes();
            let system = system_sid().unwrap().bytes();
            assert_ne!(user, system);
            let root = read_dacl(&dir).unwrap();
            assert!(root.protected, "protected DACL");
            assert_eq!(sids(&root), [user.clone(), system.clone()]);
            for ace in &root.aces {
                assert_eq!(ace.kind, ACCESS_ALLOWED);
                assert_eq!(ace.mask, FILE_ALL_ACCESS.0);
                assert_eq!(ace.flags, INHERIT_FLAGS, "inheritable, not inherited");
            }

            // Children created later inherit the same entries as the existing children.
            let new_file = dir.join("new.txt");
            let new_sub = dir.join("new_dir");
            std::fs::write(&new_file, "x").unwrap();
            std::fs::create_dir(&new_sub).unwrap();
            let inherited = u8::try_from(INHERITED_ACE.0).unwrap();
            for (old, new) in [(&old_file, &new_file), (&old_sub, &new_sub)] {
                let (old, new) = (read_dacl(old).unwrap(), read_dacl(new).unwrap());
                assert_eq!(old, new, "same entries for old and new children");
                assert!(!old.protected, "children inherit");
                assert_eq!(sids(&old), [user.clone(), system.clone()]);
                for ace in &old.aces {
                    assert_eq!(ace.kind, ACCESS_ALLOWED);
                    assert_eq!(ace.mask, FILE_ALL_ACCESS.0);
                    assert_ne!(ace.flags & inherited, 0, "inherited entry");
                }
            }
            let nested = read_dacl(&old_sub.join("inside.txt")).unwrap();
            assert_eq!(nested, read_dacl(&new_file).unwrap(), "grandchildren too");

            // Second call: already in place, no change.
            assert!(!super::super::restrict_to_current_user(&dir).unwrap());
            assert_eq!(read_dacl(&dir).unwrap(), root);
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn single_file_gets_a_protected_dacl_and_the_folder_is_untouched() {
            let dir = temp_dir("file");
            let folder_before = read_dacl(&dir).unwrap();
            let file = dir.join("copy.txt");
            std::fs::write(&file, "x").unwrap();
            assert!(!is_private_file(&file).unwrap(), "inherits from %TEMP%");

            restrict_file(&file).unwrap();

            let dacl = read_dacl(&file).unwrap();
            assert!(dacl.protected, "protected DACL");
            let user = current_user_sid().unwrap().bytes();
            let system = system_sid().unwrap().bytes();
            assert_eq!(sids(&dacl), [user, system]);
            for ace in &dacl.aces {
                assert_eq!(ace.kind, ACCESS_ALLOWED);
                assert_eq!(ace.mask, FILE_ALL_ACCESS.0);
                assert_eq!(ace.flags, 0, "explicit entry, non-inheritable");
            }
            assert!(is_private_file(&file).unwrap());
            // The folder does not change and another file next to it is not protected.
            assert_eq!(read_dacl(&dir).unwrap(), folder_before);
            let other = dir.join("other.txt");
            std::fs::write(&other, "x").unwrap();
            assert!(!read_dacl(&other).unwrap().protected);
            assert!(!is_private_file(&other).unwrap());
            assert!(restrict_file(&dir.join("missing.txt")).is_err());
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn missing_folder_is_an_error() {
            let dir = temp_dir("missing").join("absent");
            assert!(super::super::restrict_to_current_user(&dir).is_err());
        }
    }
}
