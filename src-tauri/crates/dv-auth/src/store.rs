//! Per-domain cookie files in `%APPDATA%\downVID\cookies\`, encrypted at rest.
//!
//! File names come **only** from domains that [`cookie_domain`] recognizes as a registrable
//! domain (no `..`, separator or odd character can end up in a path).
//!
//! Each domain has a `<domain>.dvcookies` file encrypted with DPAPI ([`crate::sealed`]). Old
//! plaintext `<domain>.txt` files are converted at startup with [`CookieStore::migrate_legacy`].

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dv_core::{Account, cookie_domain};
use thiserror::Error;

use crate::netscape::{CookieRecord, HEADER, count_cookie_lines, saved_at, to_netscape};
use crate::sealed::{self, EXTENSION, LEGACY_EXTENSION};

/// Cookie store errors. They never contain cookie names or values: only domains, paths and
/// system errors.
#[derive(Debug, Error)]
pub enum AuthError {
    /// The domain is not a registrable domain (e.g. `www.youtube.com`, `..`, `a/b.com`).
    #[error("invalid domain: {0:?}")]
    InvalidDomain(String),
    /// No writable cookie for the domain.
    #[error("no cookies to save for {0}")]
    NoCookies(String),
    #[error("{action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// DPAPI failed to encrypt the cookies: the file is not written.
    #[error("cookie encryption failed: {0}")]
    Encrypt(#[source] io::Error),
    /// The file does not decrypt: saved by another Windows user or on another PC, or damaged.
    #[error(
        "the cookies saved in {} cannot be decrypted (login done by another Windows user \
         or on another PC, or the file is damaged): log in to the site again",
        path.display()
    )]
    Decrypt { path: PathBuf, source: io::Error },
    /// The file lacks the expected header or content (foreign, truncated, other version).
    #[error(
        "the cookie file {} is not in the expected format: log in to the site again",
        path.display()
    )]
    UnknownFormat { path: PathBuf },
}

impl AuthError {
    /// True if the file exists but cannot be used until the user logs in again.
    pub fn needs_new_login(&self) -> bool {
        matches!(self, Self::Decrypt { .. } | Self::UnknownFormat { .. })
    }
}

pub(crate) fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> AuthError {
    let path = path.to_path_buf();
    move |source| AuthError::Io {
        action,
        path,
        source,
    }
}

/// True if `domain` is already a registrable domain in canonical form (lowercase, no `www.`).
pub fn is_valid_domain(domain: &str) -> bool {
    cookie_domain(domain).as_deref() == Some(domain)
}

/// Outcome of [`CookieStore::migrate_legacy`]: domains, never file contents.
#[derive(Debug, Default)]
pub struct Migration {
    /// `.txt` files encrypted into the new file and then deleted.
    pub migrated: Vec<String>,
    /// `.txt` files deleted because the encrypted file already existed (the encrypted one wins).
    pub superseded: Vec<String>,
    /// `.txt` files left in place: retried at the next startup.
    pub failed: Vec<(String, AuthError)>,
}

/// Store of the `<domain>.dvcookies` files.
#[derive(Debug, Clone)]
pub struct CookieStore {
    dir: PathBuf,
}

impl CookieStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Folder holding the files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of the encrypted file of `domain`, only for registrable domains.
    pub fn path_for(&self, domain: &str) -> Result<PathBuf, AuthError> {
        self.path_with(domain, EXTENSION)
    }

    fn path_with(&self, domain: &str, extension: &str) -> Result<PathBuf, AuthError> {
        if is_valid_domain(domain) {
            Ok(self.dir.join(format!("{domain}.{extension}")))
        } else {
            Err(AuthError::InvalidDomain(domain.to_owned()))
        }
    }

    /// Saves the cookies of `domain` encrypted (atomic write: temporary file in the same folder
    /// and `rename`), then deletes any old plaintext `.txt`. Returns [`AuthError::NoCookies`]
    /// if no cookie is writable: the existing file is left as is.
    pub fn save(
        &self,
        domain: &str,
        cookies: &[CookieRecord],
        saved_at_ms: i64,
    ) -> Result<Account, AuthError> {
        let path = self.path_for(domain)?;
        let text = to_netscape(cookies, saved_at_ms);
        let cookie_count = count_cookie_lines(&text);
        if cookie_count == 0 {
            return Err(AuthError::NoCookies(domain.to_owned()));
        }
        self.write_sealed(domain, &path, &text)?;
        // The new login replaces the old plaintext file; if deletion fails, the migration
        // retries at the next startup (the encrypted file wins).
        let _ = fs::remove_file(self.path_with(domain, LEGACY_EXTENSION)?);
        Ok(Account {
            domain: domain.to_owned(),
            cookie_count,
            saved_at: saved_at_ms,
        })
    }

    /// Encrypts `text` and writes it atomically to `path`. Only the encrypted form reaches disk.
    fn write_sealed(&self, domain: &str, path: &Path, text: &str) -> Result<(), AuthError> {
        let sealed = sealed::seal(text)?;
        fs::create_dir_all(&self.dir).map_err(io_error("cannot create", &self.dir))?;
        let temp = self
            .dir
            .join(format!(".{domain}.{}.tmp", uuid::Uuid::now_v7()));
        let written = write_synced(&temp, &sealed)
            .map_err(io_error("cannot write", &temp))
            .and_then(|()| fs::rename(&temp, path).map_err(io_error("cannot replace", path)));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    }

    /// Saved accounts, in domain order. A missing folder counts as empty; files whose name is
    /// not a valid domain (or that are unreadable) are ignored.
    ///
    /// An encrypted file that does not decrypt (other user or PC, damaged) stays listed with
    /// zero cookies and the file date, so the user sees it and can delete it or log in again.
    /// An old `.txt` not yet migrated is listed as before, unless the encrypted file of the
    /// same domain also exists.
    pub fn list(&self) -> Result<Vec<Account>, AuthError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(io_error("cannot read", &self.dir)(err)),
        };
        let mut sealed_accounts = BTreeMap::new();
        let mut legacy_accounts = BTreeMap::new();
        for entry in entries.flatten() {
            let Some((domain, extension)) = cookie_file(&entry) else {
                continue;
            };
            let path = entry.path();
            if extension == EXTENSION {
                let text = fs::read(&path)
                    .map_err(io_error("cannot read", &path))
                    .and_then(|bytes| sealed::unseal(&bytes, &path));
                let account = match text {
                    Ok(text) => account_from_text(domain.clone(), &text, &path),
                    Err(_) => Account {
                        domain: domain.clone(),
                        cookie_count: 0,
                        saved_at: modified_ms(&path),
                    },
                };
                sealed_accounts.insert(domain, account);
            } else if let Ok(text) = fs::read_to_string(&path) {
                legacy_accounts.insert(domain.clone(), account_from_text(domain, &text, &path));
            }
        }
        for (domain, account) in legacy_accounts {
            sealed_accounts.entry(domain).or_insert(account);
        }
        Ok(sealed_accounts.into_values().collect())
    }

    /// Deletes the encrypted file of `domain` and any old `.txt`; missing files are not an
    /// error.
    pub fn remove(&self, domain: &str) -> Result<(), AuthError> {
        for path in [
            self.path_for(domain)?,
            self.path_with(domain, LEGACY_EXTENSION)?,
        ] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(io_error("cannot delete", &path)(err)),
            }
        }
        Ok(())
    }

    /// Converts the old plaintext `<domain>.txt` files into encrypted files (call at startup).
    ///
    /// For each `.txt` with the same naming scheme as [`Self::list`]:
    /// - if the domain's encrypted file already exists, it wins and the `.txt` is deleted;
    /// - otherwise, if it is a Netscape file, it is encrypted with an atomic write and the
    ///   `.txt` is deleted **only after**;
    /// - if anything fails the `.txt` is left as is (the login is not lost) and the domain ends
    ///   up in [`Migration::failed`]: retried at the next startup.
    ///
    /// Other files in the folder are not touched. Idempotent.
    pub fn migrate_legacy(&self) -> Migration {
        let mut report = Migration::default();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return report;
        };
        for entry in entries.flatten() {
            let Some((domain, extension)) = cookie_file(&entry) else {
                continue;
            };
            if extension != LEGACY_EXTENSION {
                continue;
            }
            match self.migrate_one(&domain, &entry.path()) {
                Ok(true) => report.migrated.push(domain),
                Ok(false) => report.superseded.push(domain),
                Err(err) => report.failed.push((domain, err)),
            }
        }
        report.migrated.sort();
        report.superseded.sort();
        report.failed.sort_by(|a, b| a.0.cmp(&b.0));
        report
    }

    /// Migrates one `.txt`: `true` if encrypted, `false` if the encrypted file already existed.
    fn migrate_one(&self, domain: &str, legacy: &Path) -> Result<bool, AuthError> {
        let target = self.path_for(domain)?;
        let migrated = if target.is_file() {
            false
        } else {
            let text = fs::read_to_string(legacy).map_err(io_error("cannot read", legacy))?;
            if !text.starts_with(HEADER) {
                return Err(AuthError::UnknownFormat {
                    path: legacy.to_path_buf(),
                });
            }
            self.write_sealed(domain, &target, &text)?;
            true
        };
        fs::remove_file(legacy).map_err(io_error("cannot delete", legacy))?;
        Ok(migrated)
    }
}

/// Domain and extension of a cookie file (encrypted or old `.txt`), or `None` for foreign
/// files, folders and names that are not a registrable domain.
fn cookie_file(entry: &fs::DirEntry) -> Option<(String, &'static str)> {
    let path = entry.path();
    let extension = match path.extension()?.to_str()? {
        EXTENSION => EXTENSION,
        LEGACY_EXTENSION => LEGACY_EXTENSION,
        _ => return None,
    };
    let domain = path.file_stem()?.to_str()?.to_owned();
    (is_valid_domain(&domain) && entry.file_type().ok()?.is_file()).then_some((domain, extension))
}

fn account_from_text(domain: String, text: &str, path: &Path) -> Account {
    Account {
        cookie_count: count_cookie_lines(text),
        saved_at: saved_at(text).unwrap_or_else(|| modified_ms(path)),
        domain,
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// File modification time in Unix milliseconds (0 if unavailable).
fn modified_ms(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dv-auth-{name}-{}", uuid::Uuid::now_v7()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cookie(domain: &str, name: &str) -> CookieRecord {
        CookieRecord {
            domain: domain.to_owned(),
            name: name.to_owned(),
            value: "v".to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: name.starts_with('H'),
            expires: None,
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn decrypted(path: &Path) -> String {
        sealed::unseal(&fs::read(path).unwrap(), path).unwrap()
    }

    const LEGACY: &str = "# Netscape HTTP Cookie File\n# downvid saved_at=7\n.vimeo.com\tTRUE\t/\tFALSE\t0\tVIMEO_SID\tsecret-value\n";

    #[test]
    fn save_list_and_remove() {
        let dir = temp_dir("store");
        let store = CookieStore::new(dir.join("cookies"));
        assert!(store.list().unwrap().is_empty(), "missing folder = empty");

        let account = store
            .save(
                "youtube.com",
                &[cookie(".youtube.com", "A"), cookie("www.youtube.com", "HB")],
                1_700_000_000_000,
            )
            .unwrap();
        assert_eq!(account.cookie_count, 2);
        store
            .save("vimeo.com", &[cookie(".vimeo.com", "C")], 42)
            .unwrap();
        assert_eq!(
            names(store.dir()),
            ["vimeo.com.dvcookies", "youtube.com.dvcookies"]
        );

        let accounts = store.list().unwrap();
        assert_eq!(
            accounts,
            [
                Account {
                    domain: "vimeo.com".to_owned(),
                    cookie_count: 1,
                    saved_at: 42
                },
                Account {
                    domain: "youtube.com".to_owned(),
                    cookie_count: 2,
                    saved_at: 1_700_000_000_000
                },
            ]
        );

        store.remove("vimeo.com").unwrap();
        store.remove("vimeo.com").unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(names(store.dir()), ["youtube.com.dvcookies"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn saved_file_never_contains_cookie_data_in_clear() {
        let dir = temp_dir("clear");
        let store = CookieStore::new(&dir);
        let mut secret = cookie(".example.com", "COOKIE_NAME");
        secret.value = "cookie-value".to_owned();
        store.save("example.com", &[secret], 5).unwrap();
        let bytes = fs::read(dir.join("example.com.dvcookies")).unwrap();
        for needle in ["COOKIE_NAME", "cookie-value", "# Netscape", ".example.com"] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                "{needle} in plaintext on disk"
            );
        }
        let text = decrypted(&dir.join("example.com.dvcookies"));
        assert!(text.starts_with("# Netscape HTTP Cookie File\n"));
        assert!(text.contains("\tCOOKIE_NAME\tcookie-value\n"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_replaces_atomically_and_leaves_no_temporary_files() {
        let dir = temp_dir("atomic");
        let store = CookieStore::new(&dir);
        store
            .save("example.com", &[cookie(".example.com", "A")], 1)
            .unwrap();
        store
            .save(
                "example.com",
                &[cookie(".example.com", "B"), cookie(".example.com", "C")],
                2,
            )
            .unwrap();
        assert_eq!(names(&dir), ["example.com.dvcookies"]);
        let text = decrypted(&dir.join("example.com.dvcookies"));
        assert!(text.contains("\tB\t") && text.contains("\tC\t") && !text.contains("\tA\t"));
        assert_eq!(saved_at(&text), Some(2));

        // Replacement impossible (a folder sits where the file should be): error, no
        // temporary file left.
        let blocked = CookieStore::new(dir.join("blocked"));
        fs::create_dir_all(dir.join("blocked").join("vimeo.com.dvcookies")).unwrap();
        let err = blocked
            .save("vimeo.com", &[cookie(".vimeo.com", "A")], 3)
            .unwrap_err();
        assert!(matches!(err, AuthError::Io { .. }), "{err}");
        assert_eq!(names(&dir.join("blocked")), ["vimeo.com.dvcookies"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_replaces_a_legacy_plain_file() {
        let dir = temp_dir("save-legacy");
        fs::write(dir.join("vimeo.com.txt"), LEGACY).unwrap();
        let store = CookieStore::new(&dir);
        store
            .save("vimeo.com", &[cookie(".vimeo.com", "A")], 9)
            .unwrap();
        assert_eq!(names(&dir), ["vimeo.com.dvcookies"]);
        assert_eq!(store.list().unwrap()[0].saved_at, 9);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn nothing_to_save_keeps_the_existing_file() {
        let dir = temp_dir("empty");
        let store = CookieStore::new(&dir);
        store
            .save("example.com", &[cookie(".example.com", "A")], 1)
            .unwrap();
        let mut bad = cookie(".example.com", "B");
        bad.value = "a\nb".to_owned();
        let err = store.save("example.com", &[bad], 2).unwrap_err();
        assert!(matches!(err, AuthError::NoCookies(_)));
        assert!(!err.to_string().contains("a\nb"));
        assert_eq!(store.list().unwrap()[0].saved_at, 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_domains_are_rejected() {
        let store = CookieStore::new(temp_dir("invalid"));
        for domain in [
            "",
            "..",
            "../x.com",
            "a/b.com",
            r"a\b.com",
            "www.youtube.com",
            "YouTube.com",
            "localhost",
            "127.0.0.1",
            "co.uk",
            "x.com/../../etc",
            "a.com:80",
        ] {
            assert!(
                matches!(store.path_for(domain), Err(AuthError::InvalidDomain(_))),
                "{domain:?}"
            );
            assert!(store.remove(domain).is_err(), "{domain:?}");
            assert!(store.save(domain, &[cookie(".a.com", "A")], 1).is_err());
        }
        assert!(store.path_for("bbc.co.uk").is_ok());
        assert!(store.path_for("youtu.be").is_ok());
    }

    #[test]
    fn list_ignores_foreign_files_and_falls_back_to_modification_time() {
        let dir = temp_dir("list");
        fs::write(dir.join("notes.md"), "x").unwrap();
        fs::write(dir.join("www.youtube.com.txt"), "x").unwrap();
        fs::write(dir.join("www.youtube.com.dvcookies"), "x").unwrap();
        fs::write(dir.join(".youtube.com.0190.tmp"), "x").unwrap();
        fs::create_dir(dir.join("dir.com.txt")).unwrap();
        fs::create_dir(dir.join("dir2.com.dvcookies")).unwrap();
        fs::write(
            dir.join("vimeo.com.txt"),
            "# Netscape HTTP Cookie File\n.vimeo.com\tTRUE\t/\tFALSE\t0\ta\tb\n",
        )
        .unwrap();
        let accounts = CookieStore::new(&dir).list().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].domain, "vimeo.com");
        assert_eq!(accounts[0].cookie_count, 1);
        assert!(accounts[0].saved_at > 1_600_000_000_000, "file date");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unreadable_encrypted_files_stay_listed_and_removable() {
        let dir = temp_dir("unreadable");
        let store = CookieStore::new(&dir);
        store
            .save("youtube.com", &[cookie(".youtube.com", "A")], 3)
            .unwrap();
        // Foreign file with the right extension and a tampered encrypted one (like one from
        // another PC).
        fs::write(dir.join("vimeo.com.dvcookies"), "not encrypted").unwrap();
        let mut tampered = fs::read(dir.join("youtube.com.dvcookies")).unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        fs::write(dir.join("twitch.tv.dvcookies"), tampered).unwrap();

        let accounts = store.list().unwrap();
        let domains: Vec<&str> = accounts.iter().map(|a| a.domain.as_str()).collect();
        assert_eq!(domains, ["twitch.tv", "vimeo.com", "youtube.com"]);
        assert_eq!(accounts[0].cookie_count, 0);
        assert_eq!(accounts[1].cookie_count, 0);
        assert!(accounts[1].saved_at > 1_600_000_000_000, "file date");
        assert_eq!(accounts[2].cookie_count, 1);

        store.remove("vimeo.com").unwrap();
        store.remove("twitch.tv").unwrap();
        assert_eq!(names(&dir), ["youtube.com.dvcookies"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn encrypted_file_wins_over_a_legacy_one_in_list_and_remove_deletes_both() {
        let dir = temp_dir("both");
        let store = CookieStore::new(&dir);
        store
            .save("example.com", &[cookie(".example.com", "A")], 11)
            .unwrap();
        fs::write(dir.join("example.com.txt"), LEGACY).unwrap();
        fs::write(dir.join("vimeo.com.txt"), LEGACY).unwrap();
        let accounts = store.list().unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(
            (accounts[0].domain.as_str(), accounts[0].saved_at),
            ("example.com", 11)
        );
        assert_eq!(
            (accounts[1].domain.as_str(), accounts[1].saved_at),
            ("vimeo.com", 7)
        );

        store.remove("example.com").unwrap();
        store.remove("vimeo.com").unwrap();
        assert!(names(&dir).is_empty(), "{:?}", names(&dir));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migration_encrypts_valid_legacy_files_then_deletes_them() {
        let dir = temp_dir("migrate");
        fs::write(dir.join("vimeo.com.txt"), LEGACY).unwrap();
        let store = CookieStore::new(&dir);
        let report = store.migrate_legacy();
        assert_eq!(report.migrated, ["vimeo.com"]);
        assert!(report.superseded.is_empty() && report.failed.is_empty());
        assert_eq!(names(&dir), ["vimeo.com.dvcookies"]);
        assert_eq!(decrypted(&dir.join("vimeo.com.dvcookies")), LEGACY);
        let bytes = fs::read(dir.join("vimeo.com.dvcookies")).unwrap();
        assert!(!bytes.windows(12).any(|w| w == b"secret-value"));
        assert_eq!(
            store.list().unwrap(),
            [Account {
                domain: "vimeo.com".to_owned(),
                cookie_count: 1,
                saved_at: 7
            }]
        );

        // Idempotent: the second time there is nothing to do.
        let again = store.migrate_legacy();
        assert!(
            again.migrated.is_empty() && again.superseded.is_empty() && again.failed.is_empty()
        );
        assert_eq!(names(&dir), ["vimeo.com.dvcookies"]);
        assert!(
            CookieStore::new(dir.join("missing"))
                .migrate_legacy()
                .failed
                .is_empty()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migration_keeps_the_encrypted_file_when_both_exist() {
        let dir = temp_dir("migrate-both");
        let store = CookieStore::new(&dir);
        store
            .save("vimeo.com", &[cookie(".vimeo.com", "NEW")], 20)
            .unwrap();
        fs::write(dir.join("vimeo.com.txt"), LEGACY).unwrap();
        let report = store.migrate_legacy();
        assert_eq!(report.superseded, ["vimeo.com"]);
        assert!(report.migrated.is_empty() && report.failed.is_empty());
        assert_eq!(names(&dir), ["vimeo.com.dvcookies"]);
        let text = decrypted(&dir.join("vimeo.com.dvcookies"));
        assert!(text.contains("\tNEW\t") && !text.contains("VIMEO_SID"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_migration_keeps_the_legacy_file_and_retries_later() {
        let dir = temp_dir("migrate-fail");
        fs::write(dir.join("vimeo.com.txt"), LEGACY).unwrap();
        // A folder sits where the encrypted file should be: the atomic replacement fails.
        fs::create_dir(dir.join("vimeo.com.dvcookies")).unwrap();
        // A `.txt` with a valid name that is not a Netscape file.
        fs::write(dir.join("twitch.tv.txt"), "notes").unwrap();
        let store = CookieStore::new(&dir);
        let report = store.migrate_legacy();
        assert!(report.migrated.is_empty());
        let failed: Vec<&str> = report.failed.iter().map(|(d, _)| d.as_str()).collect();
        assert_eq!(failed, ["twitch.tv", "vimeo.com"]);
        assert!(matches!(
            report.failed[0].1,
            AuthError::UnknownFormat { .. }
        ));
        assert!(matches!(report.failed[1].1, AuthError::Io { .. }));
        for (_, err) in &report.failed {
            let shown = format!("{err} {err:?}");
            assert!(!shown.contains("VIMEO_SID") && !shown.contains("secret-value"));
            assert!(!shown.contains("notes"));
        }
        assert_eq!(
            fs::read_to_string(dir.join("vimeo.com.txt")).unwrap(),
            LEGACY
        );
        assert_eq!(
            fs::read_to_string(dir.join("twitch.tv.txt")).unwrap(),
            "notes"
        );
        assert_eq!(
            names(&dir),
            ["twitch.tv.txt", "vimeo.com.dvcookies", "vimeo.com.txt"],
            "no temporary file left"
        );

        // At the next startup the obstacle is gone: the migration succeeds.
        fs::remove_dir(dir.join("vimeo.com.dvcookies")).unwrap();
        let report = store.migrate_legacy();
        assert_eq!(report.migrated, ["vimeo.com"]);
        assert_eq!(decrypted(&dir.join("vimeo.com.dvcookies")), LEGACY);
        assert!(!dir.join("vimeo.com.txt").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migration_ignores_foreign_files() {
        let dir = temp_dir("migrate-foreign");
        for name in [
            "notes.txt",
            "www.youtube.com.txt",
            "cookies-0190.txt",
            "x.md",
        ] {
            fs::write(dir.join(name), LEGACY).unwrap();
        }
        fs::create_dir(dir.join("dir.com.txt")).unwrap();
        let report = CookieStore::new(&dir).migrate_legacy();
        assert!(report.migrated.is_empty() && report.superseded.is_empty());
        assert!(report.failed.is_empty());
        assert_eq!(
            names(&dir),
            [
                "cookies-0190.txt",
                "dir.com.txt",
                "notes.txt",
                "www.youtube.com.txt",
                "x.md"
            ]
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn new_errors_never_carry_cookie_data() {
        let path = PathBuf::from(r"C:\data\vimeo.com.dvcookies");
        let errors = [
            AuthError::Encrypt(io::Error::other("DPAPI error")),
            AuthError::Decrypt {
                path: path.clone(),
                source: io::Error::other("DPAPI error"),
            },
            AuthError::UnknownFormat { path },
        ];
        for err in errors {
            let shown = format!("{err} {err:?}");
            assert!(
                !shown.contains("SID") && !shown.contains("Netscape"),
                "{shown}"
            );
        }
        // An unreadable file yields only the path and the system error.
        let dir = temp_dir("leak");
        let file = dir.join("vimeo.com.dvcookies");
        let mut bytes = sealed::seal(LEGACY).unwrap();
        bytes.truncate(bytes.len() - 3);
        fs::write(&file, &bytes).unwrap();
        let err = sealed::read_netscape(&file).unwrap_err();
        assert!(err.needs_new_login());
        let shown = format!("{err} {err:?}");
        assert!(shown.contains("log in to the site again"), "{shown}");
        for needle in ["VIMEO_SID", "secret-value", "Netscape"] {
            assert!(!shown.contains(needle), "{shown}");
        }
        let _ = fs::remove_dir_all(dir);
    }
}
