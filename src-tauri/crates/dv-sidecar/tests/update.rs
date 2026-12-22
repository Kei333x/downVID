//! Integration tests for the yt-dlp update (`dv_sidecar::update`, `install`, `resolve`).
//!
//! A local HTTP server (a thread using `std::net`) plays the role of GitHub; the fake yt-dlp is the
//! `dv-fake-ytdlp` binary with the version written at its end (see `src/bin/dv-fake-ytdlp.rs`).
//! SHA-256 hashes are computed at runtime over the served bytes. No network, except the real test
//! with `DV_E2E=1`.
#![allow(clippy::unwrap_used)] // `unwrap` is allowed in tests

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use dv_sidecar::install::{self, InstallError};
use dv_sidecar::update::{UpdateError, hex};
use dv_sidecar::{
    Channel, HttpOptions, InstalledYtDlp, SearchDirs, UpdateAction, UpdateOutcome, UpdateSource,
    Updater, Version, YtDlpPreference, apply_update, resolve_ytdlp, ytdlp_version,
};
use sha2::{Digest, Sha256};

const FAKE: &str = env!("CARGO_BIN_EXE_dv-fake-ytdlp");
const MAGIC: &[u8] = b"DVFAKE01";
const UA: &str = "downVID/0.0.0-test (Windows)";
const EXE: &str = "yt-dlp.exe";

// ---------------------------------------------------------------- local HTTP server

#[derive(Clone)]
struct Route {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Without `Content-Length` the body ends when the connection closes.
    content_length: bool,
}

impl Route {
    fn ok(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body,
            content_length: true,
        }
    }

    fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".to_owned(), location.to_owned())],
            body: Vec::new(),
            content_length: true,
        }
    }
}

#[derive(Debug, Clone)]
struct Hit {
    method: String,
    path: String,
    user_agent: Option<String>,
}

struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits: Arc<Mutex<Vec<Hit>>> = Arc::default();
        let (r, h) = (Arc::clone(&routes), Arc::clone(&hits));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (r, h) = (Arc::clone(&r), Arc::clone(&h));
                std::thread::spawn(move || handle(stream, &r, &h));
            }
        });
        Self { base, routes, hits }
    }

    fn route(&self, path: &str, route: Route) {
        self.routes.lock().unwrap().insert(path.to_owned(), route);
    }

    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }

    fn fetched(&self, suffix: &str) -> bool {
        self.hits()
            .iter()
            .any(|hit| hit.method == "GET" && hit.path.ends_with(suffix))
    }

    fn updater(&self) -> Updater {
        Self::updater_with(UpdateSource::with_base(&self.base))
    }

    fn updater_with(source: UpdateSource) -> Updater {
        Updater::new(
            source,
            &HttpOptions {
                proxy: None,
                user_agent: UA.to_owned(),
            },
        )
        .unwrap()
    }

    /// Publishes a release: `latest` → tag, `SHA2-256SUMS` (with other lines too) and `yt-dlp.exe`.
    fn publish(&self, channel: Channel, tag: &str, exe: &[u8]) {
        let sha = hex(&Sha256::digest(exe));
        let sums = format!(
            "{zero}  yt-dlp\n{zero}  yt-dlp_linux\n{sha}  yt-dlp.exe\n{zero}  yt-dlp_x86.exe\n",
            zero = "0".repeat(64)
        );
        self.publish_raw(channel, tag, exe, sums.as_bytes());
    }

    fn publish_raw(&self, channel: Channel, tag: &str, exe: &[u8], sums: &[u8]) {
        let repo = channel.repo();
        self.route(
            &format!("/{repo}/releases/latest"),
            Route::redirect(&format!("https://github.com/{repo}/releases/tag/{tag}")),
        );
        let download = format!("/{repo}/releases/download/{tag}");
        self.route(
            &format!("{download}/SHA2-256SUMS"),
            Route::ok(sums.to_vec()),
        );
        self.route(&format!("{download}/{EXE}"), Route::ok(exe.to_vec()));
    }
}

fn handle(stream: TcpStream, routes: &Mutex<HashMap<String, Route>>, hits: &Mutex<Vec<Hit>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut user_agent = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("user-agent")
        {
            user_agent = Some(value.trim().to_owned());
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    hits.lock().unwrap().push(Hit {
        method: method.clone(),
        path: path.clone(),
        user_agent,
    });
    let route = routes.lock().unwrap().get(&path).cloned().unwrap_or(Route {
        status: 404,
        headers: Vec::new(),
        body: b"not found".to_vec(),
        content_length: true,
    });
    let mut out = stream;
    let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", route.status);
    for (name, value) in &route.headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if route.content_length {
        let _ = write!(head, "Content-Length: {}\r\n", route.body.len());
    }
    head.push_str("\r\n");
    let _ = out.write_all(head.as_bytes());
    if method != "HEAD" {
        let _ = out.write_all(&route.body);
    }
    let _ = out.flush();
}

// ---------------------------------------------------------------- folders and fake yt-dlp

/// Bytes of a fake yt-dlp that answers `version` to `--version`.
fn fake(version: &str) -> Vec<u8> {
    let mut bytes = std::fs::read(FAKE).unwrap();
    bytes.extend_from_slice(version.as_bytes());
    bytes.push(u8::try_from(version.len()).unwrap());
    bytes.extend_from_slice(MAGIC);
    bytes
}

struct Dirs {
    root: PathBuf,
    dirs: SearchDirs,
}

impl Dirs {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("dv-sidecar-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("exe")).unwrap();
        std::fs::create_dir_all(root.join("user")).unwrap();
        let dirs = SearchDirs {
            user_bin: Some(root.join("user")),
            exe_dir: Some(root.join("exe")),
            runtime: Some(root.join("temp").join("runtime")),
        };
        Self { root, dirs }
    }

    fn bundled(&self) -> PathBuf {
        self.root.join("exe").join(EXE)
    }

    fn user(&self) -> PathBuf {
        self.root.join("user").join(EXE)
    }

    fn user_dir(&self) -> PathBuf {
        self.root.join("user")
    }

    fn with_bundled(self, version: &str) -> Self {
        std::fs::write(self.bundled(), fake(version)).unwrap();
        self
    }

    fn with_user(self, version: &str) -> Self {
        std::fs::write(self.user(), fake(version)).unwrap();
        self
    }

    /// Names of the files in the user folder, sorted.
    fn user_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.user_dir())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn version_of(path: &Path) -> Option<String> {
    ytdlp_version(path, None).await.map(|v| v.to_string())
}

fn stable() -> YtDlpPreference {
    YtDlpPreference {
        channel: Channel::Stable,
        installed: None,
        bundled_version: None,
    }
}

fn preference(channel: Channel, installed: Option<(&str, Channel)>) -> YtDlpPreference {
    YtDlpPreference {
        channel,
        installed: installed.map(|(version, channel)| InstalledYtDlp {
            version: version.to_owned(),
            channel,
        }),
        bundled_version: None,
    }
}

/// Update with no copy "in use" since this startup.
async fn apply(
    updater: &Updater,
    dirs: &SearchDirs,
    preference: &YtDlpPreference,
    tag: &str,
) -> Result<UpdateOutcome, UpdateError> {
    apply_update(updater, dirs, preference, tag, None).await
}

/// Names of the files executed so far among the fake yt-dlp copies of `dirs`.
fn runs(dirs: &Dirs) -> Vec<String> {
    std::fs::read_to_string(dirs.root.join("fake-runs.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// ---------------------------------------------------------------- update

#[tokio::test]
async fn update_installs_newer_release() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    let dirs = Dirs::new("ok").with_bundled("2026.01.01");
    let updater = server.updater();

    let tag = updater.latest_tag(Channel::Stable).await.unwrap();
    assert_eq!(tag, "2026.10.26");
    let outcome = apply(&updater, &dirs.dirs, &stable(), &tag).await.unwrap();
    // The marker works: the verified `.new` was executed (`--version`).
    assert!(runs(&dirs).iter().any(|name| name == "user/yt-dlp.exe.new"));

    assert_eq!(
        outcome.action,
        UpdateAction::Installed(InstalledYtDlp {
            version: "2026.10.26".to_owned(),
            channel: Channel::Stable,
        })
    );
    assert!(outcome.updated());
    assert_eq!(outcome.from.as_deref(), Some("2026.01.01"));
    assert_eq!(outcome.to.as_deref(), Some("2026.10.26"));
    assert_eq!(dirs.user_files(), [EXE]);
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.10.26")
    );
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &stable()).await,
        Some(dirs.user())
    );
    // Every request carries the app's User-Agent; the tag is read with HEAD.
    let hits = server.hits();
    assert!(hits.iter().all(|hit| hit.user_agent.as_deref() == Some(UA)));
    assert_eq!(hits[0].method, "HEAD");
    assert!(hits[0].path.ends_with("/yt-dlp/yt-dlp/releases/latest"));
}

#[tokio::test]
async fn wrong_sha_installs_nothing() {
    let server = Server::start();
    let exe = fake("2026.10.26");
    let wrong = format!("{}  yt-dlp.exe\n", "ab".repeat(32));
    server.publish_raw(Channel::Stable, "2026.10.26", &exe, wrong.as_bytes());
    let dirs = Dirs::new("sha")
        .with_bundled("2026.01.01")
        .with_user("2026.02.02");

    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(matches!(err, UpdateError::ChecksumMismatch { .. }), "{err}");
    assert!(
        !runs(&dirs).iter().any(|name| name == "user/yt-dlp.exe.new"),
        "a file with a wrong SHA must never be executed: {:?}",
        runs(&dirs)
    );
    assert_eq!(dirs.user_files(), [EXE], "no .new left behind");
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.02.02")
    );
}

#[tokio::test]
async fn missing_sha_line_downloads_nothing() {
    let server = Server::start();
    let sums = format!("{}  yt-dlp_linux\n", "ab".repeat(32));
    server.publish_raw(
        Channel::Stable,
        "2026.10.26",
        &fake("2026.10.26"),
        sums.as_bytes(),
    );
    let dirs = Dirs::new("nosha").with_bundled("2026.01.01");

    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(matches!(err, UpdateError::ChecksumMissing), "{err}");
    assert!(!server.fetched("/yt-dlp.exe"));
    assert!(dirs.user_files().is_empty());
}

#[tokio::test]
async fn malformed_tag_downloads_nothing() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    for location in [
        "https://github.com/yt-dlp/yt-dlp/releases/tag/latest",
        "https://github.com/yt-dlp/yt-dlp/releases/tag/2026.10.26%2F..%2F..",
        "https://github.com/yt-dlp/yt-dlp/releases",
    ] {
        server.route("/yt-dlp/yt-dlp/releases/latest", Route::redirect(location));
        let err = server
            .updater()
            .latest_tag(Channel::Stable)
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::BadTag(_)), "{location}: {err}");
        assert!(!err.is_network());
    }
    // Even when passing an invalid tag directly: no request.
    let dirs = Dirs::new("badtag").with_bundled("2026.01.01");
    let err = apply(&server.updater(), &dirs.dirs, &stable(), "../../x")
        .await
        .unwrap_err();
    assert!(matches!(err, UpdateError::BadTag(_)), "{err}");
    assert!(server.hits().iter().all(|hit| hit.method == "HEAD"));
    assert!(dirs.user_files().is_empty());
}

#[tokio::test]
async fn latest_without_redirect_is_an_http_error() {
    let server = Server::start();
    server.route("/yt-dlp/yt-dlp/releases/latest", Route::ok(Vec::new()));
    let err = server
        .updater()
        .latest_tag(Channel::Stable)
        .await
        .unwrap_err();
    assert!(
        matches!(err, UpdateError::HttpStatus { status: 200, .. }),
        "{err}"
    );
    // A completed HTTP response is not a network error (the last check time is updated).
    assert!(!err.is_network());
}

#[tokio::test]
async fn network_error_is_reported_as_such() {
    // Closed port: no response.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let updater = Updater::new(
        UpdateSource::with_base(&format!("http://127.0.0.1:{port}")),
        &HttpOptions {
            proxy: None,
            user_agent: UA.to_owned(),
        },
    )
    .unwrap();
    let err = updater.latest_tag(Channel::Stable).await.unwrap_err();
    assert!(err.is_network(), "{err}");
}

#[tokio::test]
async fn oversized_files_are_rejected() {
    let server = Server::start();
    let exe = fake("2026.10.26");
    server.publish(Channel::Stable, "2026.10.26", &exe);
    let dirs = Dirs::new("big").with_bundled("2026.01.01");
    let small = UpdateSource {
        max_exe_bytes: 1000,
        ..UpdateSource::with_base(&server.base)
    };

    // With `Content-Length`: rejected before reading the body.
    let err = apply(
        &Server::updater_with(small.clone()),
        &dirs.dirs,
        &stable(),
        "2026.10.26",
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            UpdateError::TooLarge {
                file: "yt-dlp.exe",
                ..
            }
        ),
        "{err}"
    );
    assert!(dirs.user_files().is_empty());

    // Without `Content-Length`: the stream is cut off past the limit.
    let path = "/yt-dlp/yt-dlp/releases/download/2026.10.26/yt-dlp.exe";
    server.route(
        path,
        Route {
            content_length: false,
            ..Route::ok(exe)
        },
    );
    let err = apply(
        &Server::updater_with(small),
        &dirs.dirs,
        &stable(),
        "2026.10.26",
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            UpdateError::TooLarge {
                file: "yt-dlp.exe",
                ..
            }
        ),
        "{err}"
    );
    assert!(dirs.user_files().is_empty());

    // `SHA2-256SUMS` over 64 KiB.
    server.route(
        "/yt-dlp/yt-dlp/releases/download/2026.10.26/SHA2-256SUMS",
        Route {
            content_length: false,
            ..Route::ok(vec![b'a'; 64 * 1024 + 1])
        },
    );
    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            UpdateError::TooLarge {
                file: "SHA2-256SUMS",
                ..
            }
        ),
        "{err}"
    );
}

#[tokio::test]
async fn redirect_to_plain_http_is_refused() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    server.route(
        "/yt-dlp/yt-dlp/releases/download/2026.10.26/SHA2-256SUMS",
        Route::redirect(&format!("{}/elsewhere", server.base)),
    );
    let dirs = Dirs::new("redir").with_bundled("2026.01.01");
    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(matches!(err, UpdateError::Network(_)), "{err}");
    assert!(!server.fetched("/elsewhere"));
}

#[tokio::test]
async fn failing_new_version_keeps_previous_copy() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("FAIL"));
    let dirs = Dirs::new("fail")
        .with_bundled("2026.01.01")
        .with_user("2026.02.02");

    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(
        matches!(err, UpdateError::Install(InstallError::VersionCheck(_))),
        "{err}"
    );
    assert_eq!(dirs.user_files(), [EXE], "no .new or .old");
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.02.02")
    );
}

#[tokio::test]
async fn wrong_version_from_new_binary_keeps_previous_copy() {
    let server = Server::start();
    // Correct SHA but the binary reports a different version.
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.25"));
    let dirs = Dirs::new("wrongver")
        .with_bundled("2026.01.01")
        .with_user("2026.02.02");
    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(
        matches!(err, UpdateError::Install(InstallError::VersionCheck(_))),
        "{err}"
    );
    assert_eq!(dirs.user_files(), [EXE]);
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.02.02")
    );
}

#[cfg(windows)]
#[tokio::test]
async fn locked_destination_gives_clear_error_and_keeps_copy() {
    use std::os::windows::fs::OpenOptionsExt;

    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    let dirs = Dirs::new("locked")
        .with_bundled("2026.01.01")
        .with_user("2026.02.02");
    // No sharing: neither rename nor delete is possible while the file is open.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dirs.user())
        .unwrap();

    let err = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap_err();
    assert!(
        matches!(err, UpdateError::Install(InstallError::Locked(_))),
        "{err}"
    );
    assert!(
        err.to_string()
            .contains("yt-dlp is in use or locked, try again later")
    );
    drop(lock);
    assert_eq!(dirs.user_files(), [EXE], "no .new or .old");
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.02.02")
    );
}

#[cfg(windows)]
#[tokio::test]
async fn running_copy_and_old_backup_in_use_do_not_block_update() {
    use std::os::windows::fs::OpenOptionsExt;

    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    let dirs = Dirs::new("running")
        .with_bundled("2026.01.01")
        .with_user("2026.02.02");
    // A backup from a previous update that is still open (e.g. a download in progress).
    let old = dirs.user_dir().join("yt-dlp.exe.old-1");
    std::fs::write(&old, b"old").unwrap();
    let old_lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&old)
        .unwrap();
    // The current copy is running: a direct rename over it fails.
    let mut running = std::process::Command::new(dirs.user())
        .args(["--sleep-ms", "20000"])
        .spawn()
        .unwrap();

    let outcome = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26").await;
    // The backup sequence was used: the running copy ended up in a new `.old`
    // (cannot be deleted while it runs), different from the pre-existing one.
    let backups: Vec<String> = dirs
        .user_files()
        .into_iter()
        .filter(|name| name.starts_with("yt-dlp.exe.old-") && name != "yt-dlp.exe.old-1")
        .collect();
    let _ = running.kill();
    let _ = running.wait();
    let outcome = outcome.unwrap();
    assert!(matches!(outcome.action, UpdateAction::Installed(_)));
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.10.26")
    );
    assert!(old.exists(), "the backup in use stays where it is");
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert!(!dirs.user_dir().join("yt-dlp.exe.new").exists());
    drop(old_lock);
}

#[tokio::test]
async fn not_newer_does_nothing() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    let dirs = Dirs::new("same").with_bundled("2026.10.26");
    let outcome = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap();
    assert_eq!(outcome.action, UpdateAction::UpToDate);
    assert!(!outcome.updated());
    assert_eq!(outcome.from, outcome.to);
    assert!(server.hits().is_empty(), "no download");
    assert!(dirs.user_files().is_empty());

    // User copy already at the latest version.
    let dirs = Dirs::new("same-user")
        .with_bundled("2026.01.01")
        .with_user("2026.10.26");
    let outcome = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap();
    assert_eq!(outcome.action, UpdateAction::UpToDate);
    assert_eq!(outcome.to.as_deref(), Some("2026.10.26"));
}

#[tokio::test]
async fn leftovers_are_cleaned_before_update() {
    let server = Server::start();
    let dirs = Dirs::new("leftovers").with_bundled("2026.10.26");
    std::fs::write(dirs.user_dir().join("yt-dlp.exe.new"), b"orphan").unwrap();
    std::fs::write(dirs.user_dir().join("yt-dlp.exe.old-5"), b"old").unwrap();
    let outcome = apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap();
    assert_eq!(outcome.cleaned, 2);
    assert!(dirs.user_files().is_empty());
}

#[tokio::test]
async fn channel_switch_installs_older_release_of_chosen_channel() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.20", &fake("2026.10.20"));
    let dirs = Dirs::new("switch")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26.123456");
    let to_stable = preference(
        Channel::Stable,
        Some(("2026.10.26.123456", Channel::Nightly)),
    );

    let tag = server.updater().latest_tag(Channel::Stable).await.unwrap();
    let outcome = apply(&server.updater(), &dirs.dirs, &to_stable, &tag)
        .await
        .unwrap();
    assert_eq!(
        outcome.action,
        UpdateAction::Installed(InstalledYtDlp {
            version: "2026.10.20".to_owned(),
            channel: Channel::Stable,
        })
    );
    // Before, the bundled copy was in use (the nightly belongs to another channel).
    assert_eq!(outcome.from.as_deref(), Some("2026.10.01"));
    assert_eq!(
        version_of(&dirs.user()).await.as_deref(),
        Some("2026.10.20")
    );
}

#[tokio::test]
async fn channel_switch_to_release_older_than_bundled_removes_user_copy() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.09.01", &fake("2026.09.01"));
    let dirs = Dirs::new("switch-rm")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26.123456");
    let to_stable = preference(
        Channel::Stable,
        Some(("2026.10.26.123456", Channel::Nightly)),
    );
    let outcome = apply(&server.updater(), &dirs.dirs, &to_stable, "2026.09.01")
        .await
        .unwrap();
    assert_eq!(outcome.action, UpdateAction::RemovedUserCopy);
    assert_eq!(outcome.to.as_deref(), Some("2026.10.01"));
    assert!(dirs.user_files().is_empty());
    assert!(!server.fetched("/yt-dlp.exe"));
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &stable()).await,
        Some(dirs.bundled())
    );
}

#[tokio::test]
async fn nightly_channel_uses_nightly_repository() {
    let server = Server::start();
    server.publish(
        Channel::Nightly,
        "2026.10.26.010203",
        &fake("2026.10.26.010203"),
    );
    let dirs = Dirs::new("nightly").with_bundled("2026.10.01");
    let nightly = preference(Channel::Nightly, None);
    let updater = server.updater();
    let tag = updater.latest_tag(Channel::Nightly).await.unwrap();
    let outcome = apply(&updater, &dirs.dirs, &nightly, &tag).await.unwrap();
    assert_eq!(
        outcome.action,
        UpdateAction::Installed(InstalledYtDlp {
            version: "2026.10.26.010203".to_owned(),
            channel: Channel::Nightly,
        })
    );
    assert!(
        server
            .hits()
            .iter()
            .all(|hit| hit.path.starts_with("/yt-dlp/yt-dlp-nightly-builds/"))
    );
}

#[tokio::test]
async fn removal_of_user_copy_in_use_is_deferred_to_startup() {
    let server = Server::start();
    let dirs = Dirs::new("switch-defer")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26.123456");
    let to_stable = preference(
        Channel::Stable,
        Some(("2026.10.26.123456", Channel::Nightly)),
    );
    // The queue and subscriptions have used the user copy since this startup.
    let outcome = apply_update(
        &server.updater(),
        &dirs.dirs,
        &to_stable,
        "2026.09.01",
        Some(&dirs.user()),
    )
    .await
    .unwrap();
    assert_eq!(outcome.action, UpdateAction::RemovalDeferred);
    assert!(outcome.updated());
    assert!(dirs.user().exists(), "the copy in use is not touched");
    // Different channel: the selection does not prefer it already.
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &to_stable).await,
        Some(dirs.bundled())
    );

    // Next startup: the cleanup removes it before the selection.
    let cleanup = install::startup_cleanup(&dirs.user_dir(), true).await;
    assert!(cleanup.user_copy_gone);
    assert!(dirs.user_files().is_empty());
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &stable()).await,
        Some(dirs.bundled())
    );
}

#[tokio::test]
async fn startup_cleanup_without_pending_removal_keeps_user_copy() {
    let dirs = Dirs::new("startup-keep").with_user("2026.10.26");
    std::fs::write(dirs.user_dir().join("yt-dlp.exe.new"), b"orphan").unwrap();
    let cleanup = install::startup_cleanup(&dirs.user_dir(), false).await;
    assert_eq!(cleanup.leftovers, 1);
    assert!(!cleanup.user_copy_gone);
    assert_eq!(dirs.user_files(), [EXE]);
}

#[cfg(windows)]
#[tokio::test]
async fn locked_user_copy_is_not_reported_as_removed() {
    use std::os::windows::fs::OpenOptionsExt;

    let server = Server::start();
    let dirs = Dirs::new("switch-locked")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26.123456");
    let to_stable = preference(
        Channel::Stable,
        Some(("2026.10.26.123456", Channel::Nightly)),
    );
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dirs.user())
        .unwrap();
    // Copy not in use by the queue but locked: the removal fails and the file stays.
    let result = apply(&server.updater(), &dirs.dirs, &to_stable, "2026.09.01").await;
    assert!(
        matches!(result, Err(UpdateError::Install(InstallError::Locked(_)))),
        "{result:?}"
    );
    // The startup cleanup fails too: the copy is still there and it reports so.
    let cleanup = install::startup_cleanup(&dirs.user_dir(), true).await;
    assert!(!cleanup.user_copy_gone);
    drop(lock);
    assert!(dirs.user().exists());
}

#[cfg(windows)]
#[tokio::test]
async fn remove_user_copy_works_while_it_runs() {
    let dirs = Dirs::new("remove-running").with_user("2026.10.26");
    let mut running = std::process::Command::new(dirs.user())
        .args(["--sleep-ms", "20000"])
        .spawn()
        .unwrap();
    let result = install::remove_user_copy(&dirs.user_dir()).await;
    let files = dirs.user_files();
    let _ = running.kill();
    let _ = running.wait();
    result.unwrap();
    assert!(!dirs.user().exists());
    // The running file was moved to a `.old` (cannot be deleted while it runs).
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].starts_with("yt-dlp.exe.old-"), "{files:?}");
}

#[tokio::test]
async fn known_bundled_version_skips_running_the_bundled_copy() {
    let dirs = Dirs::new("res-known")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26");
    let known = YtDlpPreference {
        bundled_version: Version::parse("2026.11.01"),
        ..stable()
    };
    // The known version (from the lock) wins over the real one and the bundled copy does not run.
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &known).await,
        Some(dirs.bundled())
    );
    assert_eq!(
        runs(&dirs),
        ["user/yt-dlp.exe"],
        "only the user copy was executed"
    );
}

// ---------------------------------------------------------------- copy selection

#[tokio::test]
async fn resolve_prefers_user_copy_only_when_newer() {
    let older = Dirs::new("res-older")
        .with_bundled("2026.10.01")
        .with_user("2026.09.01");
    assert_eq!(
        resolve_ytdlp(&older.dirs, &stable()).await,
        Some(older.bundled())
    );

    let newer = Dirs::new("res-newer")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26");
    assert_eq!(
        resolve_ytdlp(&newer.dirs, &stable()).await,
        Some(newer.user())
    );

    let same = Dirs::new("res-same")
        .with_bundled("2026.10.01")
        .with_user("2026.10.01");
    assert_eq!(
        resolve_ytdlp(&same.dirs, &stable()).await,
        Some(same.bundled())
    );
}

#[tokio::test]
async fn resolve_ignores_unreadable_user_copy() {
    let broken = Dirs::new("res-broken")
        .with_bundled("2026.10.01")
        .with_user("FAIL");
    assert_eq!(
        resolve_ytdlp(&broken.dirs, &stable()).await,
        Some(broken.bundled())
    );

    // It is not even an executable.
    let garbage = Dirs::new("res-garbage").with_bundled("2026.10.01");
    std::fs::write(garbage.user(), b"not an exe").unwrap();
    assert_eq!(
        resolve_ytdlp(&garbage.dirs, &stable()).await,
        Some(garbage.bundled())
    );
}

#[tokio::test]
async fn resolve_ignores_user_copy_of_other_channel() {
    let dirs = Dirs::new("res-channel")
        .with_bundled("2026.10.01")
        .with_user("2026.10.26.123456");
    let installed = Some(("2026.10.26.123456", Channel::Nightly));
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &preference(Channel::Stable, installed)).await,
        Some(dirs.bundled())
    );
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &preference(Channel::Nightly, installed)).await,
        Some(dirs.user())
    );
}

#[tokio::test]
async fn resolve_rereads_a_replaced_copy() {
    let dirs = Dirs::new("res-cache")
        .with_bundled("2026.10.01")
        .with_user("2026.09.01");
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &stable()).await,
        Some(dirs.bundled())
    );
    // Same path, different file (different size): the cache must not answer.
    std::fs::write(dirs.user(), fake("2026.10.26.1")).unwrap();
    assert_eq!(
        resolve_ytdlp(&dirs.dirs, &stable()).await,
        Some(dirs.user())
    );
}

// ---------------------------------------------------------------- real GitHub

/// Only with `DV_E2E=1`: reads the stable tag from GitHub and verifies the asset's SHA-256,
/// without installing it.
#[tokio::test]
async fn e2e_real_github_stable_release() {
    if std::env::var("DV_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set DV_E2E=1 for the real test");
        return;
    }
    let updater = Updater::new(
        UpdateSource::github(),
        &HttpOptions {
            proxy: None,
            user_agent: format!("downVID/{} (Windows)", env!("CARGO_PKG_VERSION")),
        },
    )
    .unwrap();
    let tag = updater.latest_tag(Channel::Stable).await.unwrap();
    eprintln!("latest stable: {tag}");
    let expected = updater
        .expected_sha256(Channel::Stable, &tag)
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("dv-sidecar-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("yt-dlp.exe.download");
    updater
        .download_verified(Channel::Stable, &tag, &expected, &dest)
        .await
        .unwrap();
    let size = std::fs::metadata(&dest).unwrap().len();
    eprintln!("yt-dlp.exe {tag}: {size} bytes, SHA-256 {}", hex(&expected));
    assert!(size > 1024 * 1024);
    let _ = std::fs::remove_dir_all(&dir);
}

/// yt-dlp unpacks itself into `TEMP` and leaves the files there if it is killed: never in the
/// folder of the user, which the app does not clean.
#[tokio::test]
async fn version_checks_unpack_in_the_folder_of_the_app() {
    let server = Server::start();
    server.publish(Channel::Stable, "2026.10.26", &fake("2026.10.26"));
    let dirs = Dirs::new("runtime").with_bundled("2026.10.01");
    apply(&server.updater(), &dirs.dirs, &stable(), "2026.10.26")
        .await
        .unwrap();
    resolve_ytdlp(&dirs.dirs, &stable()).await.unwrap();
    let used = std::fs::read_to_string(dirs.root.join("fake-temp.log")).unwrap();
    assert!(used.lines().count() >= 2, "{used}");
    let expected = dirs.dirs.runtime.clone().unwrap();
    for line in used.lines() {
        assert_eq!(Path::new(line), expected);
    }
}
