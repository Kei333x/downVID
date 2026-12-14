//! Picking the cookie file for a URL and temporary copies for yt-dlp.
//!
//! yt-dlp with `--cookies FILE` rewrites the file on exit: it always gets a **copy**, never the
//! original saved by the login. The saved file is encrypted: the copy is the decrypted Netscape
//! text, written with [`write_plain_copy`] and deleted when the run ends.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use dv_core::cookie_domain;

use crate::sealed::{self, EXTENSION, LEGACY_EXTENSION};
use crate::store::{AuthError, io_error};

/// Prefix of temporary copy names (`cookies-<uuid v7>.txt`).
pub const COPY_PREFIX: &str = "cookies-";
const COPY_SUFFIX: &str = ".txt";

/// Domains whose file is searched for a URL of `domain`, in order: aliases lead to the domain
/// where the login happens; `x.com` and `twitter.com` are searched for each other.
pub fn candidate_domains(domain: &str) -> Vec<&str> {
    match domain {
        "youtu.be" | "youtube-nocookie.com" => vec!["youtube.com"],
        "fb.watch" => vec!["facebook.com"],
        "redd.it" => vec!["reddit.com"],
        "x.com" => vec!["x.com", "twitter.com"],
        "twitter.com" => vec!["twitter.com", "x.com"],
        other => vec![other],
    }
}

/// Cookie file in `dir` to use for `url`, if any: for each candidate domain the encrypted file
/// and, failing that, an old `.txt` not yet migrated (so an existing login is never ignored).
pub fn cookies_file_for(url: &str, dir: &Path) -> Option<PathBuf> {
    let domain = cookie_domain(url)?;
    candidate_domains(&domain)
        .into_iter()
        .flat_map(|candidate| {
            [EXTENSION, LEGACY_EXTENSION].map(|ext| dir.join(format!("{candidate}.{ext}")))
        })
        .find(|path| path.is_file())
}

/// Writes to `dest` the plaintext Netscape text of the cookie file `source` (decrypted if it is
/// an encrypted file), to pass it to yt-dlp. This is the only intended way to create a copy.
///
/// `source` is read and decrypted **before** `dest` is created: a file that does not decrypt
/// leaves no copy. `dest` is created empty, gets a protected DACL with only the current user and
/// `SYSTEM` ([`crate::acl::restrict_file_to_current_user`], the folder does not change) and the
/// content **only after**: never a plaintext copy with broad permissions. If the permissions or
/// the write fail, `dest` is deleted.
pub fn write_plain_copy(source: &Path, dest: &Path) -> Result<(), AuthError> {
    write_plain_copy_with(source, dest, crate::acl::restrict_file_to_current_user)
}

/// [`write_plain_copy`] with the permissions step injectable (tests make it fail).
fn write_plain_copy_with(
    source: &Path,
    dest: &Path,
    restrict: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), AuthError> {
    let text = sealed::read_netscape(source)?;
    let mut file = fs::File::create(dest).map_err(io_error("cannot create", dest))?;
    // The open handle keeps its write access even after the DACL change.
    let written = restrict(dest)
        .map_err(io_error("cannot set permissions of", dest))
        .and_then(|()| {
            file.write_all(&text)
                .map_err(io_error("cannot write", dest))
        });
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(dest);
    }
    written
}

/// Temporary plaintext copy of a cookie file, deleted on drop (also on error or when a future
/// is abandoned). If deletion fails, [`remove_stale_copies`] removes the copy at the next
/// startup.
#[derive(Debug)]
pub struct CookieCopy {
    path: PathBuf,
}

impl CookieCopy {
    /// Writes the text of `source` to `<temp_dir>\cookies-<uuid v7>.txt` with
    /// [`write_plain_copy`] (creates `temp_dir` if missing).
    pub fn create(source: &Path, temp_dir: &Path) -> Result<Self, AuthError> {
        fs::create_dir_all(temp_dir).map_err(io_error("cannot create", temp_dir))?;
        let path = temp_dir.join(format!(
            "{COPY_PREFIX}{}{COPY_SUFFIX}",
            uuid::Uuid::now_v7()
        ));
        write_plain_copy(source, &path)?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for CookieCopy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Name of the cookie copy in a queue job's folder (`<temp>\<id>\cookies.txt`).
pub const JOB_COPY_NAME: &str = "cookies.txt";

/// Deletes the cookie copies left in `temp_dir` after an abrupt app shutdown: the
/// `cookies-*.txt` files in the folder (analysis and feeds) and the `cookies.txt` files in its
/// direct subfolders (queue job folders). Returns how many it deleted.
pub fn remove_stale_copies(temp_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let stale =
            if kind.is_file() && name.starts_with(COPY_PREFIX) && name.ends_with(COPY_SUFFIX) {
                Some(entry.path())
            } else if kind.is_dir() {
                let job_copy = entry.path().join(JOB_COPY_NAME);
                job_copy.is_file().then_some(job_copy)
            } else {
                None
            };
        if let Some(path) = stale
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;
    use crate::{CookieRecord, CookieStore};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dv-auth-{name}-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Saves a cookie for `domain` with the encrypted store and returns the Netscape text.
    fn save(dir: &Path, domain: &str) -> String {
        let record = CookieRecord {
            domain: format!(".{domain}"),
            name: "SID".to_owned(),
            value: format!("value-{domain}"),
            path: "/".to_owned(),
            secure: true,
            http_only: false,
            expires: None,
        };
        CookieStore::new(dir)
            .save(domain, std::slice::from_ref(&record), 1)
            .unwrap();
        crate::to_netscape(&[record], 1)
    }

    #[test]
    fn direct_domain_and_subdomains() {
        let dir = temp_dir("lookup");
        save(&dir, "vimeo.com");
        save(&dir, "bbc.co.uk");
        assert_eq!(
            cookies_file_for("https://player.vimeo.com/video/1", &dir),
            Some(dir.join("vimeo.com.dvcookies"))
        );
        assert_eq!(
            cookies_file_for("https://www.bbc.co.uk/iplayer/x", &dir),
            Some(dir.join("bbc.co.uk.dvcookies"))
        );
        assert_eq!(
            cookies_file_for("https://youtube.com/watch?v=1", &dir),
            None
        );
        assert_eq!(cookies_file_for("http://127.0.0.1/x", &dir), None);
        assert_eq!(cookies_file_for("not a url", &dir), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn aliases() {
        let dir = temp_dir("alias");
        for name in ["youtube.com", "facebook.com", "reddit.com"] {
            fs::write(dir.join(format!("{name}.dvcookies")), "x").unwrap();
        }
        let file = |url: &str| cookies_file_for(url, &dir);
        assert_eq!(
            file("https://youtu.be/abc"),
            Some(dir.join("youtube.com.dvcookies"))
        );
        assert_eq!(
            file("https://www.youtube-nocookie.com/embed/abc"),
            Some(dir.join("youtube.com.dvcookies"))
        );
        assert_eq!(
            file("https://music.youtube.com/watch?v=1"),
            Some(dir.join("youtube.com.dvcookies"))
        );
        assert_eq!(
            file("https://fb.watch/xyz/"),
            Some(dir.join("facebook.com.dvcookies"))
        );
        assert_eq!(
            file("https://redd.it/abc"),
            Some(dir.join("reddit.com.dvcookies"))
        );

        // x.com and twitter.com are searched for each other; the exact domain's file wins.
        assert_eq!(file("https://x.com/u/status/1"), None);
        fs::write(dir.join("twitter.com.dvcookies"), "x").unwrap();
        assert_eq!(
            file("https://x.com/u/status/1"),
            Some(dir.join("twitter.com.dvcookies"))
        );
        fs::write(dir.join("x.com.dvcookies"), "x").unwrap();
        assert_eq!(
            file("https://x.com/u/status/1"),
            Some(dir.join("x.com.dvcookies"))
        );
        assert_eq!(
            file("https://mobile.twitter.com/u/status/1"),
            Some(dir.join("twitter.com.dvcookies"))
        );
        fs::remove_file(dir.join("twitter.com.dvcookies")).unwrap();
        assert_eq!(
            file("https://twitter.com/u/status/1"),
            Some(dir.join("x.com.dvcookies"))
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn encrypted_file_wins_and_a_legacy_one_is_never_ignored() {
        let dir = temp_dir("legacy");
        fs::write(dir.join("vimeo.com.txt"), "x").unwrap();
        assert_eq!(
            cookies_file_for("https://vimeo.com/1", &dir),
            Some(dir.join("vimeo.com.txt"))
        );
        fs::write(dir.join("vimeo.com.dvcookies"), "x").unwrap();
        assert_eq!(
            cookies_file_for("https://vimeo.com/1", &dir),
            Some(dir.join("vimeo.com.dvcookies"))
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_directory_is_not_a_cookie_file() {
        let dir = temp_dir("dir");
        fs::create_dir(dir.join("vimeo.com.dvcookies")).unwrap();
        fs::create_dir(dir.join("vimeo.com.txt")).unwrap();
        assert_eq!(cookies_file_for("https://vimeo.com/1", &dir), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn copies_are_plain_netscape_distinct_and_removed_on_drop() {
        let dir = temp_dir("copy");
        let expected = save(&dir, "vimeo.com");
        let source = dir.join("vimeo.com.dvcookies");
        let sealed_before = fs::read(&source).unwrap();
        let temp = dir.join("temp");
        let a = CookieCopy::create(&source, &temp).unwrap();
        let b = CookieCopy::create(&source, &temp).unwrap();
        assert_ne!(a.path(), b.path());
        assert_ne!(a.path(), source);
        assert!(a.path().starts_with(&temp));
        let name = a.path().file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with(COPY_PREFIX) && name.ends_with(COPY_SUFFIX),
            "{name}"
        );
        // The copy is the original Netscape text, byte for byte identical.
        assert_eq!(fs::read_to_string(a.path()).unwrap(), expected);
        assert_eq!(fs::read_to_string(b.path()).unwrap(), expected);
        // yt-dlp rewrites the copy: the encrypted original does not change.
        fs::write(a.path(), "rewritten").unwrap();
        assert_eq!(fs::read(&source).unwrap(), sealed_before);
        let (pa, pb) = (a.path().to_path_buf(), b.path().to_path_buf());
        drop(a);
        drop(b);
        assert!(!pa.exists() && !pb.exists());
        assert!(matches!(
            CookieCopy::create(&dir.join("missing.dvcookies"), &temp),
            Err(AuthError::Io { .. })
        ));
        assert_eq!(fs::read_dir(&temp).unwrap().count(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn undecryptable_file_is_an_error_and_leaves_no_copy() {
        let dir = temp_dir("copy-bad");
        save(&dir, "vimeo.com");
        let source = dir.join("vimeo.com.dvcookies");
        let mut bytes = fs::read(&source).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x01;
        fs::write(&source, &bytes).unwrap();
        fs::write(dir.join("x.com.dvcookies"), "foreign").unwrap();
        let temp = dir.join("temp");

        let err = CookieCopy::create(&source, &temp).unwrap_err();
        assert!(matches!(err, AuthError::Decrypt { .. }), "{err}");
        assert!(err.needs_new_login());
        let err = CookieCopy::create(&dir.join("x.com.dvcookies"), &temp).unwrap_err();
        assert!(matches!(err, AuthError::UnknownFormat { .. }), "{err}");
        assert_eq!(fs::read_dir(&temp).unwrap().count(), 0, "no copy");

        let dest = dir.join("job").join(JOB_COPY_NAME);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        assert!(write_plain_copy(&source, &dest).is_err());
        assert!(!dest.exists(), "no job copy");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn plain_copy_is_private_to_the_user_and_the_folder_is_untouched() {
        let dir = temp_dir("copy-acl");
        save(&dir, "vimeo.com");
        let source = dir.join("vimeo.com.dvcookies");
        let temp = dir.join("temp");
        let copy = CookieCopy::create(&source, &temp).unwrap();
        assert!(crate::acl::is_private_file(copy.path()).unwrap());
        let job = dir.join("job");
        fs::create_dir(&job).unwrap();
        let dest = job.join(JOB_COPY_NAME);
        write_plain_copy(&source, &dest).unwrap();
        assert!(crate::acl::is_private_file(&dest).unwrap());
        // Other files next to it (e.g. the job's video) keep their inherited permissions.
        for folder in [&temp, &job] {
            let other = folder.join("video.mp4.part");
            fs::write(&other, "x").unwrap();
            assert!(!crate::acl::is_private_file(&other).unwrap());
        }
        drop(copy);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_permissions_leave_no_copy() {
        let dir = temp_dir("copy-acl-fail");
        save(&dir, "vimeo.com");
        let source = dir.join("vimeo.com.dvcookies");
        let dest = dir.join(JOB_COPY_NAME);
        let err = write_plain_copy_with(&source, &dest, |_| {
            Err(std::io::Error::other("permissions denied"))
        })
        .unwrap_err();
        assert!(matches!(err, AuthError::Io { .. }), "{err}");
        assert!(!err.needs_new_login());
        let shown = format!("{err} {err:?}");
        assert!(
            !shown.contains("value-") && !shown.contains("SID"),
            "{shown}"
        );
        assert!(!dest.exists(), "no plaintext copy with broad permissions");
        // The content is not written before the permissions: at the permissions step it is empty.
        let size = std::cell::Cell::new(u64::MAX);
        write_plain_copy_with(&source, &dest, |path| {
            size.set(fs::metadata(path)?.len());
            crate::acl::restrict_file_to_current_user(path)
        })
        .unwrap();
        assert_eq!(size.get(), 0);
        assert!(fs::metadata(&dest).unwrap().len() > 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_plain_file_is_copied_as_is() {
        let dir = temp_dir("copy-legacy");
        let source = dir.join("vimeo.com.txt");
        fs::write(&source, "# Netscape HTTP Cookie File\n").unwrap();
        let dest = dir.join(JOB_COPY_NAME);
        write_plain_copy(&source, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), fs::read(&source).unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_copies_are_removed_at_startup() {
        let dir = temp_dir("stale");
        fs::write(dir.join("cookies-0190aaaa.txt"), "x").unwrap();
        fs::write(dir.join("cookies-0190bbbb.txt"), "x").unwrap();
        fs::write(dir.join("cookies.txt"), "x").unwrap();
        fs::write(dir.join("other.txt"), "x").unwrap();
        fs::create_dir(dir.join("0190-job")).unwrap();
        fs::write(dir.join("0190-job").join("cookies.txt"), "x").unwrap();
        fs::write(dir.join("0190-job").join("video.mp4.part"), "x").unwrap();
        fs::create_dir_all(dir.join("0191-job").join("sub")).unwrap();
        fs::write(dir.join("0191-job").join("sub").join("cookies.txt"), "x").unwrap();
        assert_eq!(remove_stale_copies(&dir), 3);
        assert!(dir.join("cookies.txt").exists(), "only in subfolders");
        assert!(dir.join("other.txt").exists());
        assert!(!dir.join("0190-job").join("cookies.txt").exists());
        assert!(dir.join("0190-job").join("video.mp4.part").exists());
        assert!(
            dir.join("0191-job")
                .join("sub")
                .join("cookies.txt")
                .exists(),
            "only one level"
        );
        assert_eq!(remove_stale_copies(&dir.join("missing")), 0);
        let _ = fs::remove_dir_all(dir);
    }
}
