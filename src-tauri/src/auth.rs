//! Site login window and cookie saving.
//!
//! The user logs in to the site in an app window with a separate `WebView2` profile
//! (`%LOCALAPPDATA%\downVID\webview-auth`); "I have logged in" reads the site's cookies and
//! saves them with [`CookieStore`]. yt-dlp then receives them with `--cookies` (always on a copy).
//!
//! Rules:
//! - reading cookies blocks waiting for the event loop: it happens **only** from `async` commands,
//!   inside `spawn_blocking`, never from synchronous handlers (deadlock on Windows);
//! - `save` holds the session mutex throughout, clears the session and **then** closes the
//!   window; closing the window manually (`Destroyed`) cancels the session without reading
//!   cookies;
//! - cookie names and values never end up in logs, errors or events (no `{:?}` on `Cookie`).
//!
//! The window loads remote pages: in Tauri 2 an `invoke` from a remote origin is rejected
//! because no capability with `remote.urls` covers it. This does not hold for the app's own
//! origin, though: without an `AppManifest` in `tauri-build` the ACL does not bind the app's
//! commands to the capabilities (and thus to the `main` window only), so the frontend loaded
//! from `http://tauri.localhost/` in this window could call all of them. Two defenses:
//! - main frame: `on_navigation` (in wry only `NavigationStarting`, i.e. the main frame)
//!   rejects the app's hosts and local ones (`crate::capture::allows_navigation`), and
//!   [`login_target`] does not open the window on them;
//! - iframes: `on_navigation` does not see them. The frontend's HTML pages are served with the
//!   `Content-Security-Policy` HTTP header (tauri 2.12.5) that contains
//!   `frame-ancestors 'none'` (`tauri.conf.json`): a site cannot embed them. This holds for the
//!   frontend bundled in the app, not for the dev server (`localhost:1420`, no header).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use dv_auth::{AuthError, CookieRecord, CookieStore};
use dv_core::{Account, ErrorCode, Settings, UserError, cookie_domain, cookie_matches};
use tauri::webview::Cookie;
use tauri::{
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tokio::sync::{Mutex, MutexGuard};

/// Fixed label of the login window (only one at a time).
pub const LOGIN_LABEL: &str = "login";

/// Fictitious first label used to tell whether a cookie also applies to subdomains (see
/// [`mark_domain_cookies`]).
const PROBE_LABEL: &str = "downvid-probe";

/// Login session in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Session {
    /// Registrable domain of the site (e.g. `example.com`).
    domain: String,
    /// Identifies the window: its `Destroyed` event cancels only its own session.
    window: u64,
    /// Browser arguments (proxy) the window was created with: they cannot change afterwards.
    browser_args: Option<String>,
}

/// Account state: cookie store and the login window session.
pub struct Auth {
    app: AppHandle,
    store: CookieStore,
    /// `WebView2` profile of the login window.
    profile_dir: PathBuf,
    session: Mutex<Option<Session>>,
    next_window: AtomicU64,
}

impl Auth {
    pub fn new(app: AppHandle, cookies_dir: PathBuf, profile_dir: PathBuf) -> Self {
        Self {
            app,
            store: CookieStore::new(cookies_dir),
            profile_dir,
            session: Mutex::new(None),
            next_window: AtomicU64::new(1),
        }
    }

    /// Folder of the cookie files (for `AnalyzeTools::cookies_dir`).
    pub fn cookies_dir(&self) -> &Path {
        self.store.dir()
    }

    /// Saved accounts.
    pub async fn list(&self) -> Result<Vec<Account>, UserError> {
        let store = self.store.clone();
        blocking(move || store.list()).await
    }

    /// Deletes a domain's cookies (the login window profile is kept).
    pub async fn remove(&self, domain: String) -> Result<(), UserError> {
        let store = self.store.clone();
        blocking(move || store.remove(&domain)).await
    }

    /// Closes the login window without saving.
    pub async fn cancel(&self) {
        let mut session = self.session.lock().await;
        *session = None;
        if let Some(window) = self.app.get_webview_window(LOGIN_LABEL)
            && let Err(err) = window.close()
        {
            log::warn!("login window not closed: {err}");
        }
    }

    /// Closes the login window if it was opened with a different proxy: it cannot change network.
    pub async fn proxy_changed(&self, proxy: Option<&str>) {
        let mut session = self.session.lock().await;
        let args = crate::capture::webview_args(proxy);
        if !session
            .as_ref()
            .is_some_and(|s| is_outdated(s, args.as_ref()))
        {
            return;
        }
        let window = self.app.get_webview_window(LOGIN_LABEL);
        let closed = window.map(|window| window.close());
        if let Some(Err(err)) = &closed {
            log::warn!("login window not closed: {err}");
        }
        end_if_gone(&mut session, closed.as_ref().map(Result::is_ok));
    }

    /// Saves the session site's cookies, closes the window and returns the account.
    pub async fn save(&self) -> Result<Account, UserError> {
        // The mutex stays locked until the end: no open or cancel can interleave.
        let mut session = self.session.lock().await;
        let Some(current) = session.clone() else {
            return Err(no_session());
        };
        let Some(window) = self.app.get_webview_window(LOGIN_LABEL) else {
            *session = None;
            return Err(no_session());
        };
        let domain = current.domain.clone();
        let reader = window.clone();
        let wanted = domain.clone();
        let cookies = tauri::async_runtime::spawn_blocking(move || read_cookies(&reader, &wanted))
            .await
            .map_err(|err| internal("cookie read interrupted", &err))?
            .map_err(|err| internal("cookie read failed", &err))?;
        if cookies.is_empty() {
            return Err(not_logged_in(&domain));
        }
        let store = self.store.clone();
        let target = domain.clone();
        let account = blocking(move || store.save(&target, &cookies, now_ms()))
            .await
            .map_err(|err| {
                if err.code == ErrorCode::LoginRequired {
                    not_logged_in(&domain)
                } else {
                    err
                }
            })?;
        // Clear the session first, then close: closing is not a cancellation.
        *session = None;
        if let Err(err) = window.close() {
            log::warn!("login window not closed: {err}");
        }
        Ok(account)
    }
}

/// `true` if the window of `session` was created for another proxy than the one of `args`.
fn is_outdated(session: &Session, args: Result<&Option<String>, &String>) -> bool {
    args != Ok(&session.browser_args)
}

/// Forgets the session of a window that has been closed or that no longer exists. `closed` is the
/// outcome of closing it, `None` if there was no window.
fn end_if_gone(session: &mut Option<Session>, closed: Option<bool>) {
    if closed != Some(false) {
        *session = None;
    }
}

/// Takes the session and reads the proxy in force. The settings stay locked until the session is
/// taken: a change of the proxy then finds the session and closes its window. Same order of the
/// locks as `set_settings`, which calls [`Auth::proxy_changed`] while holding the settings.
async fn session_and_proxy<'a, T>(
    session: &'a Mutex<T>,
    settings: &Mutex<Settings>,
) -> (MutexGuard<'a, T>, Option<String>) {
    let settings = settings.lock().await;
    let session = session.lock().await;
    (session, settings.proxy.clone())
}

/// Opens the login window on `url` (or brings it to the front, navigating to `url`).
///
/// The window uses the same proxy as yt-dlp; if the `WebView` cannot use it, it does not open:
/// the site would see the real address of a user who believes they are behind the proxy.
pub async fn open(
    auth: &Arc<Auth>,
    url: &str,
    settings: &Mutex<Settings>,
) -> Result<(), UserError> {
    let (url, domain) = login_target(url)?;
    let (mut session, proxy) = session_and_proxy(&auth.session, settings).await;
    let browser_args =
        crate::capture::webview_args(proxy.as_deref()).map_err(|reason| UserError {
            code: ErrorCode::Unsupported,
            message:
                "The login window cannot use the proxy in Settings: use an http:// or socks5:// \
                  proxy, or remove it."
                    .to_owned(),
            detail: Some(reason),
        })?;
    let title = login_title(&url);
    if let Some(window) = auth.app.get_webview_window(LOGIN_LABEL) {
        let closing = || UserError {
            code: ErrorCode::Unknown,
            message: "The login window is closing: try again in a moment.".to_owned(),
            detail: None,
        };
        // The window exists: without a session it is already closing (after a save).
        let Some(current) = session.as_mut() else {
            return Err(closing());
        };
        if current.browser_args != browser_args {
            // The proxy changed while the window was open: it would still use the old network.
            return match window.close() {
                Ok(()) => {
                    *session = None;
                    Err(closing())
                }
                Err(err) => {
                    log::warn!("login window not closed: {err}");
                    Err(closing())
                }
            };
        }
        current.domain = domain;
        for result in [
            window.navigate(url),
            window.set_title(&title),
            window.unminimize(),
            window.show(),
            window.set_focus(),
        ] {
            if let Err(err) = result {
                log::warn!("login window: {err}");
            }
        }
        return Ok(());
    }

    let id = auth.next_window.fetch_add(1, Ordering::Relaxed);
    let mut builder = WebviewWindowBuilder::new(&auth.app, LOGIN_LABEL, WebviewUrl::External(url));
    if let Some(args) = &browser_args {
        builder = builder.additional_browser_args(args);
    }
    let window = builder
        .title(title)
        .inner_size(1000.0, 750.0)
        .center()
        .data_directory(auth.profile_dir.clone())
        // A third-party site's page cannot download files to disk or open schemes other
        // than http(s).
        .on_download(|_, _| false)
        .on_navigation(allows_login_navigation)
        // There is no address bar: the title says which site is asking for the password.
        .on_page_load(|window, payload| {
            if let Err(err) = window.set_title(&login_title(payload.url())) {
                log::warn!("login window: {err}");
            }
        })
        .build()
        .map_err(|err| UserError {
            code: ErrorCode::Unknown,
            message: "Could not open the login window.".to_owned(),
            detail: Some(err.to_string()),
        })?;
    let weak = Arc::downgrade(auth);
    window.on_window_event(move |event| {
        // Manual close: cancel this window's session. No cookie reading here
        // (synchronous handler: deadlock).
        if matches!(event, WindowEvent::Destroyed)
            && let Some(auth) = weak.upgrade()
        {
            tauri::async_runtime::spawn(async move {
                let mut session = auth.session.lock().await;
                if session.as_ref().is_some_and(|s| s.window == id) {
                    *session = None;
                }
            });
        }
    });
    *session = Some(Session {
        domain,
        window: id,
        browser_args,
    });
    Ok(())
}

/// Title of the login window for the page it shows. The registrable domain comes first, so a long
/// host name made to look like another site cannot push it out of view.
fn login_title(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match cookie_domain(host) {
        Some(domain) if domain != host => format!("Log in to {domain} ({host})"),
        _ => format!("Log in to {host}"),
    }
}

/// The login window navigates only to `http(s)` and never to the app's or this computer's
/// hosts: same rules as the video lookup window.
fn allows_login_navigation(url: &Url) -> bool {
    crate::capture::allows_navigation(url)
}

/// URL of the login window and registrable domain: only `http(s)` with a valid domain,
/// never the app's or this computer's hosts.
pub fn login_target(url: &str) -> Result<(Url, String), UserError> {
    let invalid = || UserError {
        code: ErrorCode::Unsupported,
        message: "Invalid address: use a site link that starts with http:// or https://."
            .to_owned(),
        detail: Some(url.to_owned()),
    };
    let parsed = Url::parse(url.trim()).map_err(|_| invalid())?;
    // Same rules as navigation: never an open (and empty) window on the app or on local hosts.
    if !allows_login_navigation(&parsed) {
        return Err(invalid());
    }
    let host = parsed.host_str().ok_or_else(invalid)?;
    let domain = cookie_domain(host).ok_or_else(invalid)?;
    Ok((parsed, domain))
}

/// Reads the domain's cookies from the window. **Blocking**: only inside `spawn_blocking`.
fn read_cookies(window: &WebviewWindow, domain: &str) -> tauri::Result<Vec<CookieRecord>> {
    let mut records: Vec<CookieRecord> = window
        .cookies()?
        .iter()
        .filter(|c| c.domain().is_some_and(|d| cookie_matches(d, domain)))
        .filter_map(to_record)
        .collect();
    mark_domain_cookies(&mut records, |host, path| {
        let url = Url::parse(&format!("https://{PROBE_LABEL}.{host}{path}")).ok()?;
        let found = window.cookies_for_url(url).ok()?;
        Some(
            found
                .iter()
                .filter(|c| c.domain() == Some(host) && c.path().unwrap_or("/") == path)
                .map(|c| (c.name().to_owned(), c.value().to_owned()))
                .collect(),
        )
    });
    Ok(records)
}

/// Browser cookie without the host-only/domain distinction (see [`mark_domain_cookies`]).
fn to_record(cookie: &Cookie<'_>) -> Option<CookieRecord> {
    let expires = match cookie.expires() {
        Some(tauri::webview::cookie::Expiration::DateTime(at)) => {
            #[allow(
                clippy::cast_precision_loss,
                reason = "Unix seconds: exact in f64 up to 2^53"
            )]
            let seconds = at.unix_timestamp() as f64;
            Some(seconds)
        }
        _ => None,
    };
    Some(CookieRecord {
        domain: cookie.domain()?.to_owned(),
        name: cookie.name().to_owned(),
        value: cookie.value().to_owned(),
        path: cookie.path().unwrap_or_default().to_owned(),
        secure: cookie.secure().unwrap_or(false),
        http_only: cookie.http_only().unwrap_or(false),
        expires,
    })
}

/// Name and value of a cookie returned by the probe (in memory only).
type NameValue = (String, String);

/// Restores the leading dot on domain cookies.
///
/// `WebView2` reports `.example.com` for a domain cookie and `example.com` for a host-only one,
/// but `Cookie::domain()` of the `cookie` crate **strips** the leading dot and there is no other
/// public access to the original value. To rebuild it, `WebView2` is asked for the cookies valid
/// for a fictitious subdomain (`downvid-probe.<domain><path>`): domain cookies are there,
/// host-only ones are not. `probe(domain, path)` returns the (name, value) pairs found; if the
/// probe is not possible (`None`) the cookie is treated as a domain cookie, which yt-dlp also
/// sends to subdomains (a choice that does not break the login).
///
/// Each pair found marks **only one** record: if a host-only cookie and a domain cookie with the
/// same name exist for the same domain and path, only the one returned by the probe (recognized
/// by its value) becomes a domain cookie. Pairs and values stay in memory: never in logs or
/// errors.
pub fn mark_domain_cookies(
    records: &mut [CookieRecord],
    probe: impl Fn(&str, &str) -> Option<Vec<NameValue>>,
) {
    let mut found: HashMap<(String, String), Option<Vec<NameValue>>> = HashMap::new();
    for record in records.iter_mut() {
        if record.domain.starts_with('.') {
            continue;
        }
        let path = if record.path.is_empty() {
            "/".to_owned()
        } else {
            record.path.clone()
        };
        let pairs = found
            .entry((record.domain.clone(), path))
            .or_insert_with_key(|(host, path)| probe(host, path));
        let domain_cookie = match pairs {
            None => true,
            Some(pairs) => pairs
                .iter()
                .position(|(name, value)| *name == record.name && *value == record.value)
                .map(|index| pairs.swap_remove(index))
                .is_some(),
        };
        if domain_cookie {
            record.domain.insert(0, '.');
        }
    }
}

/// Runs a store operation outside the async runtime.
async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, AuthError> + Send + 'static,
) -> Result<T, UserError> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|err| internal("cookie operation interrupted", &err))?
        .map_err(|err| store_error(&err))
}

fn store_error(err: &AuthError) -> UserError {
    match err {
        AuthError::InvalidDomain(domain) => UserError {
            code: ErrorCode::Unsupported,
            message: format!("Invalid domain: {domain}"),
            detail: None,
        },
        AuthError::NoCookies(_) => UserError {
            code: ErrorCode::LoginRequired,
            message: "No cookies to save.".to_owned(),
            detail: None,
        },
        AuthError::Io { .. } | AuthError::Encrypt(_) => UserError {
            code: ErrorCode::WriteFailed,
            message: "Could not save or read the account cookies.".to_owned(),
            detail: Some(err.to_string()),
        },
        // A file that cannot be decrypted: the user logs in again (never `LoginRequired`, which
        // `save` would turn into "login not completed").
        AuthError::Decrypt { .. } | AuthError::UnknownFormat { .. } => UserError {
            code: ErrorCode::Unknown,
            message: "The saved login data cannot be read: remove the account and log in \
                      again."
                .to_owned(),
            detail: Some(err.to_string()),
        },
    }
}

fn internal(what: &str, err: &dyn std::fmt::Display) -> UserError {
    UserError {
        code: ErrorCode::Unknown,
        message: "Could not read the login from the window.".to_owned(),
        detail: Some(format!("{what}: {err}")),
    }
}

fn no_session() -> UserError {
    UserError {
        code: ErrorCode::Unknown,
        message: "No login window is open.".to_owned(),
        detail: None,
    }
}

fn not_logged_in(domain: &str) -> UserError {
    UserError {
        code: ErrorCode::LoginRequired,
        message: format!("No login found for {domain}: complete the login and try again"),
        detail: None,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    /// `set_settings` closes the window of the old proxy by looking at the session: the proxy must
    /// not change between the moment it is read and the moment the session is taken.
    #[tokio::test]
    async fn proxy_cannot_change_before_the_session_is_taken() {
        let settings = Arc::new(Mutex::new(Settings {
            proxy: Some("http://old.example:1".to_owned()),
            ..Settings::default()
        }));
        let session = Arc::new(Mutex::new(()));
        let busy = session.lock().await;
        let opening = tokio::spawn({
            let (session, settings) = (Arc::clone(&session), Arc::clone(&settings));
            async move { session_and_proxy(&session, &settings).await.1 }
        });
        // One thread: after this the task waits for the session.
        tokio::task::yield_now().await;
        assert!(settings.try_lock().is_err(), "the proxy can change now");
        drop(busy);
        let proxy = opening.await.expect("task");
        assert_eq!(proxy.as_deref(), Some("http://old.example:1"));
        assert!(settings.try_lock().is_ok());
    }

    #[test]
    fn proxy_change_ends_the_session_of_a_window_that_is_gone() {
        let session = Session {
            domain: "example.com".to_owned(),
            window: 1,
            browser_args: None,
        };
        let changed = Some("--proxy-server=http://new.example:1".to_owned());
        assert!(!is_outdated(&session, Ok(&None)));
        assert!(is_outdated(&session, Ok(&changed)));
        assert!(is_outdated(&session, Err(&"unusable".to_owned())));
        for (closed, kept) in [(Some(true), false), (None, false), (Some(false), true)] {
            let mut current = Some(session.clone());
            end_if_gone(&mut current, closed);
            assert_eq!(current.is_some(), kept, "{closed:?}");
        }
    }

    #[test]
    fn login_window_never_loads_the_app_or_local_hosts() {
        let url = |s: &str| Url::parse(s).expect("url");
        for bad in [
            "http://tauri.localhost/",
            "https://tauri.localhost/",
            "http://ipc.localhost/",
            "http://localhost:1420/",
            "http://127.0.0.1/",
            "http://[::1]/",
        ] {
            assert!(!allows_login_navigation(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn login_window_navigates_only_over_http() {
        let url = |s: &str| Url::parse(s).expect("url");
        assert!(allows_login_navigation(&url(
            "https://accounts.example.com/login"
        )));
        assert!(allows_login_navigation(&url("http://example.com/")));
        for bad in [
            "file:///C:/Windows/win.ini",
            "tauri://localhost/",
            "ms-msdt:/id",
            "javascript:alert(1)",
            "data:text/html,x",
        ] {
            assert!(!allows_login_navigation(&url(bad)), "{bad}");
        }
    }

    fn record(domain: &str, name: &str, path: &str) -> CookieRecord {
        CookieRecord {
            domain: domain.to_owned(),
            name: name.to_owned(),
            value: "v".to_owned(),
            path: path.to_owned(),
            secure: true,
            http_only: false,
            expires: None,
        }
    }

    #[test]
    fn login_title_puts_the_real_domain_first() {
        let title = |raw: &str| login_title(&Url::parse(raw).expect("url"));
        assert_eq!(title("https://example.com/login"), "Log in to example.com");
        assert_eq!(
            title("https://accounts.bank.example.com.evil.net/login"),
            "Log in to evil.net (accounts.bank.example.com.evil.net)"
        );
    }

    #[test]
    fn login_target_accepts_only_http_sites() {
        let (url, domain) = login_target(" https://www.youtube.com/ ").unwrap();
        assert_eq!(domain, "youtube.com");
        assert_eq!(url.as_str(), "https://www.youtube.com/");
        assert_eq!(
            login_target("http://accounts.bbc.co.uk/signin").unwrap().1,
            "bbc.co.uk"
        );
        for bad in [
            "",
            "youtube.com",
            "file:///C:/x",
            "javascript:alert(1)",
            "ftp://youtube.com",
            "http://localhost:1420",
            "http://127.0.0.1/",
            "https://co.uk/",
            "tauri://localhost",
            "http://tauri.localhost/",
            "https://tauri.localhost/",
            "http://ipc.localhost/",
            "http://x.localhost/",
            "http://accounts.example.localhost/",
            "http://[::1]/",
        ] {
            let err = login_target(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::Unsupported, "{bad:?}");
        }
    }

    #[test]
    fn domain_cookies_get_the_leading_dot_back() {
        let mut records = vec![
            record("youtube.com", "SID", "/"),
            record("youtube.com", "__Host-X", "/"),
            record("www.youtube.com", "VISITOR", ""),
            record("youtube.com", "PATHED", "/a"),
            record(".youtube.com", "ALREADY", "/"),
            record("accounts.youtube.com", "UNKNOWN", "/"),
        ];
        let calls = std::cell::Cell::new(0);
        mark_domain_cookies(&mut records, |host, path| {
            calls.set(calls.get() + 1);
            match (host, path) {
                ("youtube.com", "/") => Some(vec![pair("SID", "v")]),
                ("youtube.com", "/a") => Some(vec![pair("PATHED", "v")]),
                ("www.youtube.com", "/") => Some(Vec::new()),
                _ => None,
            }
        });
        let domains: Vec<&str> = records.iter().map(|r| r.domain.as_str()).collect();
        assert_eq!(
            domains,
            [
                ".youtube.com",
                "youtube.com",
                "www.youtube.com",
                ".youtube.com",
                ".youtube.com",
                ".accounts.youtube.com",
            ]
        );
        // One probe per (domain, path) pair.
        assert_eq!(calls.get(), 4);
    }

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_owned(), value.to_owned())
    }

    #[test]
    fn same_name_host_only_and_domain_cookies_stay_distinct() {
        let probe =
            |host: &str, _path: &str| (host == "youtube.com").then(|| vec![pair("SID", "domain")]);
        // In both orders only the cookie returned by the probe becomes a domain cookie.
        let mut records = vec![
            record("youtube.com", "SID", "/"),
            record("youtube.com", "SID", "/"),
        ];
        records[0].value = "host".to_owned();
        records[1].value = "domain".to_owned();
        mark_domain_cookies(&mut records, probe);
        assert_eq!(records[0].domain, "youtube.com");
        assert_eq!(records[1].domain, ".youtube.com");

        records.reverse();
        records[0].domain = "youtube.com".to_owned();
        mark_domain_cookies(&mut records, probe);
        assert_eq!(records[0].domain, ".youtube.com");
        assert_eq!(records[0].value, "domain");
        assert_eq!(records[1].domain, "youtube.com");

        // Same name and same value: one pair found marks only one record.
        let mut twins = vec![
            record("youtube.com", "SID", "/"),
            record("youtube.com", "SID", "/"),
        ];
        mark_domain_cookies(&mut twins, |_, _| Some(vec![pair("SID", "v")]));
        let marked = twins.iter().filter(|r| r.domain.starts_with('.')).count();
        assert_eq!(marked, 1);
    }

    #[test]
    fn store_errors_never_carry_cookie_data() {
        let err = store_error(&AuthError::NoCookies("x.com".to_owned()));
        assert_eq!(err.code, ErrorCode::LoginRequired);
        assert_eq!(
            not_logged_in("vimeo.com").message,
            "No login found for vimeo.com: complete the login and try again"
        );

        // Real errors from the encrypted store: only domains, paths and system errors.
        let dir = std::env::temp_dir().join(format!(
            "downvid-auth-errors-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let store = CookieStore::new(&dir);
        let mut secret = record(".vimeo.com", "SECRET_NAME", "/");
        secret.value = "SECRET_VALUE".to_owned();
        store.save("vimeo.com", &[secret], 1).unwrap();
        let file = store.path_for("vimeo.com").unwrap();
        let mut bytes = std::fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        std::fs::write(&file, &bytes).unwrap();
        let decrypt = dv_auth::CookieCopy::create(&file, &dir.join("temp")).unwrap_err();
        std::fs::write(&file, b"# Netscape HTTP Cookie File\n.vimeo.com\tTRUE\t/\tTRUE\t0\tSECRET_NAME\tSECRET_VALUE\n").unwrap();
        let unknown = dv_auth::CookieCopy::create(&file, &dir.join("temp")).unwrap_err();
        let encrypt = AuthError::Encrypt(std::io::Error::other("DPAPI error"));
        for err in [decrypt, unknown, encrypt] {
            let user = store_error(&err);
            assert_ne!(user.code, ErrorCode::LoginRequired, "{err}");
            let shown = format!("{err} {err:?} {user:?}");
            assert!(
                !shown.contains("SECRET_NAME") && !shown.contains("SECRET_VALUE"),
                "{shown}"
            );
        }
        // The account stays listed and can be removed.
        assert_eq!(store.list().unwrap()[0].domain, "vimeo.com");
        store.remove("vimeo.com").unwrap();
        assert!(store.list().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
