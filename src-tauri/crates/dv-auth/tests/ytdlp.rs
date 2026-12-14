//! Format compatibility with the **real yt-dlp binary**.
//!
//! Runs only if the sidecar exists in `src-tauri/binaries/` (otherwise the test returns
//! immediately). No network: the URL is local and unreachable.

#![allow(clippy::unwrap_used, reason = "test")]

use std::path::{Path, PathBuf};
use std::process::Command;

use dv_auth::{CookieCopy, CookieRecord, CookieStore, to_netscape};

fn yt_dlp() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../binaries/yt-dlp-x86_64-pc-windows-msvc.exe");
    path.is_file().then_some(path)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("dv-auth-ytdlp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn cookie(domain: &str, name: &str, http_only: bool, expires: Option<f64>) -> CookieRecord {
    CookieRecord {
        domain: domain.to_owned(),
        name: name.to_owned(),
        value: format!("value-{name}"),
        path: "/".to_owned(),
        secure: true,
        http_only,
        expires,
    }
}

/// Runs `yt-dlp --cookies <file> --simulate` on an unreachable local URL and returns its
/// stderr.
fn run(yt_dlp: &Path, cookies: &Path) -> String {
    let output = Command::new(yt_dlp)
        .args(["--ignore-config", "--simulate", "--socket-timeout", "5"])
        .arg("--cookies")
        .arg(cookies)
        .args(["--", "http://127.0.0.1:9/video"])
        .env("PYTHONIOENCODING", "utf-8")
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn generated_file_is_accepted_by_real_ytdlp() {
    let Some(yt_dlp) = yt_dlp() else {
        // Sidecar missing: nothing to verify.
        return;
    };
    let dir = temp_dir("ok");
    let cookies = [
        cookie(".example.com", "domain", false, Some(1_900_000_000.0)),
        cookie("www.example.com", "hostonly", false, Some(1_900_000_000.5)),
        cookie(".example.com", "httponly", true, Some(1_900_000_000.0)),
        cookie("login.example.com", "hostonlyhttp", true, None),
        cookie(".example.com", "session", false, None),
        cookie(".example.com", "expired", false, Some(-1.0)),
    ];
    // Saved as the app does: encrypted with the store; yt-dlp receives the decrypted copy.
    let store = CookieStore::new(dir.join("cookies"));
    store
        .save("example.com", &cookies, 1_700_000_000_000)
        .unwrap();
    let original = store.path_for("example.com").unwrap();
    let before = std::fs::read(&original).unwrap();

    let copy = CookieCopy::create(&original, &dir.join("temp")).unwrap();
    assert_eq!(
        std::fs::read_to_string(copy.path()).unwrap(),
        to_netscape(&cookies, 1_700_000_000_000),
        "plaintext copy identical to the original Netscape text"
    );
    let stderr = run(&yt_dlp, copy.path());
    assert!(
        !stderr.contains("invalid Netscape format"),
        "file rejected:\n{stderr}"
    );
    assert!(
        !stderr.contains("skipping cookie file entry"),
        "lines discarded:\n{stderr}"
    );
    // yt-dlp rewrites the `--cookies` file on exit: the loaded cookies are still there.
    let rewritten = std::fs::read_to_string(copy.path()).unwrap();
    for name in ["domain", "hostonly", "httponly", "hostonlyhttp"] {
        assert!(
            rewritten.contains(&format!("\t{name}\tvalue-{name}")),
            "{name} not loaded by yt-dlp:\n{rewritten}"
        );
    }
    // The copy rewritten by yt-dlp keeps the protected DACL (user and SYSTEM only).
    assert!(
        dv_auth::acl::is_private_file(copy.path()).unwrap(),
        "copy permissions lost after yt-dlp rewrote it"
    );
    // The original is never passed to yt-dlp.
    assert_eq!(std::fs::read(&original).unwrap(), before);
    let copy_path = copy.path().to_path_buf();
    drop(copy);
    assert!(!copy_path.exists(), "copy deleted on drop");
    let _ = std::fs::remove_dir_all(dir);
}

/// Test control: a row with an inconsistent column 2 makes yt-dlp reject the whole file, so the
/// absence of the message above is meaningful.
#[test]
fn incoherent_row_is_rejected_by_real_ytdlp() {
    let Some(yt_dlp) = yt_dlp() else {
        // Sidecar missing: nothing to verify.
        return;
    };
    let dir = temp_dir("bad");
    let file = dir.join("bad.txt");
    std::fs::write(
        &file,
        "# Netscape HTTP Cookie File\nwww.example.com\tTRUE\t/\tFALSE\t0\tn\tv\n",
    )
    .unwrap();
    let stderr = run(&yt_dlp, &file);
    assert!(
        stderr.contains("invalid Netscape format"),
        "expected rejection:\n{stderr}"
    );
    let _ = std::fs::remove_dir_all(dir);
}
