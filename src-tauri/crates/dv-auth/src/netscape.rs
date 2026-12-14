//! Netscape `cookies.txt` format compatible with yt-dlp.
//!
//! Each line: `domain \t subdomains \t path \t secure \t expiry \t name \t value`.
//! Constraints verified against the project's yt-dlp binary:
//! - column 2 must be `TRUE` **if and only if** the domain starts with `.`: otherwise
//!   `http.cookiejar` rejects the whole file ("invalid Netscape format");
//! - the expiry must be a non-negative integer (`-1` makes the line be discarded); `0` = session;
//! - `HttpOnly` cookies have the `#HttpOnly_` prefix before the domain.

use std::fmt;

/// First line of the file.
pub const HEADER: &str = "# Netscape HTTP Cookie File";
/// Comment line with the save time (Unix milliseconds).
pub const SAVED_AT_PREFIX: &str = "# downvid saved_at=";
/// Prefix of `HttpOnly` cookies (curl convention, also read by yt-dlp).
pub const HTTP_ONLY_PREFIX: &str = "#HttpOnly_";
/// Maximum expiry written: 9999-12-31 (beyond it, some parsers cannot handle the date).
const MAX_EXPIRES: i64 = 253_402_300_799;

/// A cookie read from the browser, already independent of Tauri.
///
/// `Debug` does not show the name or the value.
#[derive(Clone, PartialEq)]
pub struct CookieRecord {
    /// Domain as reported by the browser: with the leading dot for domain cookies, without it
    /// for host-only ones.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Expiry in Unix seconds; `None` = session cookie.
    pub expires: Option<f64>,
}

impl fmt::Debug for CookieRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieRecord")
            .field("domain", &self.domain)
            .field("name", &"<hidden>")
            .field("value", &"<hidden>")
            .field("path", &self.path)
            .field("secure", &self.secure)
            .field("http_only", &self.http_only)
            .field("expires", &self.expires)
            .finish()
    }
}

/// Text of the `cookies.txt` file: header, `saved_at` line, then one line per valid cookie.
/// Cookies that would break the format are discarded (see [`netscape_line`]).
pub fn to_netscape(cookies: &[CookieRecord], saved_at_ms: i64) -> String {
    let mut text = format!("{HEADER}\n{SAVED_AT_PREFIX}{saved_at_ms}\n");
    for line in cookies.iter().filter_map(netscape_line) {
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// Line for a cookie, or `None` if the cookie cannot be represented without breaking the format
/// (empty name or value, control characters such as tab or newline, invalid domain).
pub fn netscape_line(cookie: &CookieRecord) -> Option<String> {
    if !valid_domain(&cookie.domain) || !valid_field(&cookie.name) || !valid_field(&cookie.value) {
        return None;
    }
    let path = if cookie.path.is_empty() {
        "/"
    } else if valid_field(&cookie.path) {
        cookie.path.as_str()
    } else {
        return None;
    };
    let include_subdomains = if cookie.domain.starts_with('.') {
        "TRUE"
    } else {
        "FALSE"
    };
    let prefix = if cookie.http_only {
        HTTP_ONLY_PREFIX
    } else {
        ""
    };
    let secure = if cookie.secure { "TRUE" } else { "FALSE" };
    Some(format!(
        "{prefix}{}\t{include_subdomains}\t{path}\t{secure}\t{}\t{}\t{}",
        cookie.domain,
        expires_field(cookie.expires),
        cookie.name,
        cookie.value
    ))
}

/// Expiry in whole seconds `>= 1`; session, missing, non-finite or `< 1` → `0`.
fn expires_field(expires: Option<f64>) -> i64 {
    match expires {
        Some(seconds) if seconds.is_finite() && seconds >= 1.0 => {
            let whole = seconds.trunc();
            if whole >= 253_402_300_799.0 {
                MAX_EXPIRES
            } else {
                // `whole` is an integer between 1 and `MAX_EXPIRES`: the conversion is exact.
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "integer value already limited to the i64 range"
                )]
                let seconds = whole as i64;
                seconds
            }
        }
        _ => 0,
    }
}

/// Domain: non-empty, printable ASCII without spaces, not only dots, and not mistakable for a
/// comment (`#`, `$`).
fn valid_domain(domain: &str) -> bool {
    !domain.trim_start_matches('.').is_empty()
        && domain.chars().all(|c| c.is_ascii_graphic())
        && !domain.starts_with(['#', '$'])
}

/// Name, value or path: non-empty and without control characters (tab, `\r`, `\n`, …).
fn valid_field(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

/// Cookie lines of a file: non-empty and not comments; those with `#HttpOnly_` count.
pub fn count_cookie_lines(text: &str) -> u32 {
    let count = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && (!line.starts_with('#') || line.starts_with(HTTP_ONLY_PREFIX))
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Save time from the `# downvid saved_at=` line.
pub fn saved_at(text: &str) -> Option<i64> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(SAVED_AT_PREFIX))
        .and_then(|ms| ms.trim().parse().ok())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use super::*;

    fn cookie(domain: &str, name: &str, value: &str) -> CookieRecord {
        CookieRecord {
            domain: domain.to_owned(),
            name: name.to_owned(),
            value: value.to_owned(),
            path: "/".to_owned(),
            secure: true,
            http_only: false,
            expires: Some(1_900_000_000.0),
        }
    }

    fn rows(text: &str) -> Vec<Vec<&str>> {
        text.lines()
            .filter(|l| !l.starts_with("# "))
            .map(|l| l.split('\t').collect())
            .collect()
    }

    #[test]
    fn header_and_saved_at() {
        let text = to_netscape(&[], 1_700_000_000_123);
        assert_eq!(
            text,
            "# Netscape HTTP Cookie File\n# downvid saved_at=1700000000123\n"
        );
        assert_eq!(saved_at(&text), Some(1_700_000_000_123));
        assert_eq!(count_cookie_lines(&text), 0);
    }

    #[test]
    fn column_two_matches_the_leading_dot_on_every_row() {
        let mut http_only = cookie(".youtube.com", "SID", "abc");
        http_only.http_only = true;
        let mut host_only_http = cookie("accounts.youtube.com", "HSID", "x");
        host_only_http.http_only = true;
        let cookies = [
            cookie(".youtube.com", "PREF", "f1=1"),
            cookie("www.youtube.com", "VISITOR", "v"),
            http_only,
            host_only_http,
        ];
        let text = to_netscape(&cookies, 1);
        let rows = rows(&text);
        assert_eq!(rows.len(), 4);
        for row in &rows {
            assert_eq!(row.len(), 7, "{row:?}");
            let domain = row[0].strip_prefix(HTTP_ONLY_PREFIX).unwrap_or(row[0]);
            assert_eq!(row[1] == "TRUE", domain.starts_with('.'), "{row:?}");
            assert!(row[1] == "TRUE" || row[1] == "FALSE");
        }
        assert_eq!(rows[0][..2], [".youtube.com", "TRUE"]);
        assert_eq!(rows[1][..2], ["www.youtube.com", "FALSE"]);
        assert_eq!(rows[2][..2], ["#HttpOnly_.youtube.com", "TRUE"]);
        assert_eq!(rows[3][..2], ["#HttpOnly_accounts.youtube.com", "FALSE"]);
        assert_eq!(count_cookie_lines(&text), 4);
    }

    #[test]
    fn full_line_layout() {
        let line = netscape_line(&cookie(".vimeo.com", "vuid", "pl1.2")).unwrap();
        assert_eq!(line, ".vimeo.com\tTRUE\t/\tTRUE\t1900000000\tvuid\tpl1.2");
        let mut plain = cookie("vimeo.com", "a", "b c=d;e");
        plain.secure = false;
        plain.path = "/sub".to_owned();
        assert_eq!(
            netscape_line(&plain).unwrap(),
            "vimeo.com\tFALSE\t/sub\tFALSE\t1900000000\ta\tb c=d;e"
        );
    }

    #[test]
    fn expiry_rules() {
        let field = |expires: Option<f64>| {
            let mut c = cookie(".a.com", "n", "v");
            c.expires = expires;
            netscape_line(&c)
                .unwrap()
                .split('\t')
                .nth(4)
                .unwrap()
                .to_owned()
        };
        assert_eq!(field(None), "0");
        assert_eq!(field(Some(-1.0)), "0");
        assert_eq!(field(Some(-1_700_000_000.0)), "0");
        assert_eq!(field(Some(0.0)), "0");
        assert_eq!(field(Some(0.5)), "0");
        assert_eq!(field(Some(f64::NAN)), "0");
        assert_eq!(field(Some(f64::INFINITY)), "0");
        assert_eq!(field(Some(f64::NEG_INFINITY)), "0");
        assert_eq!(field(Some(1.0)), "1");
        assert_eq!(field(Some(1_700_000_000.75)), "1700000000");
        assert_eq!(field(Some(1e300)), "253402300799");
    }

    #[test]
    fn empty_path_becomes_root() {
        let mut c = cookie("x.com", "n", "v");
        c.path = String::new();
        assert_eq!(netscape_line(&c).unwrap().split('\t').nth(2), Some("/"));
    }

    #[test]
    fn rows_that_would_break_the_format_are_dropped() {
        let mut bad_path = cookie(".a.com", "n", "v");
        bad_path.path = "/a\tb".to_owned();
        let bad = [
            cookie(".a.com", "", "v"),
            cookie(".a.com", "n", ""),
            cookie(".a.com", "n\tx", "v"),
            cookie(".a.com", "n", "v\tx"),
            cookie(".a.com", "n", "v\nx"),
            cookie(".a.com", "n", "v\rx"),
            cookie(".a.com", "n\n", "v"),
            cookie("", "n", "v"),
            cookie(".", "n", "v"),
            cookie("a b.com", "n", "v"),
            cookie("a\t.com", "n", "v"),
            cookie("#a.com", "n", "v"),
            bad_path,
        ];
        for c in &bad {
            assert!(netscape_line(c).is_none(), "{c:?}");
        }
        let mut all = bad.to_vec();
        all.push(cookie(".a.com", "ok", "1"));
        let text = to_netscape(&all, 5);
        assert_eq!(text.lines().count(), 3);
        assert_eq!(count_cookie_lines(&text), 1);
        for line in text.lines().skip(2) {
            assert_eq!(line.split('\t').count(), 7);
        }
    }

    #[test]
    fn debug_hides_name_and_value() {
        let text = format!("{:?}", cookie(".a.com", "SECRETNAME", "SECRETVALUE"));
        assert!(!text.contains("SECRETNAME") && !text.contains("SECRETVALUE"));
        assert!(text.contains(".a.com"));
    }

    #[test]
    fn counting_ignores_comments_and_blank_lines() {
        let text = "# Netscape HTTP Cookie File\n\n# comment\n#HttpOnly_.a.com\tTRUE\t/\tFALSE\t0\tn\tv\n.a.com\tTRUE\t/\tFALSE\t0\tm\tw\n  \n";
        assert_eq!(count_cookie_lines(text), 2);
        assert_eq!(saved_at(text), None);
        assert_eq!(saved_at("# downvid saved_at=abc\n"), None);
    }
}
