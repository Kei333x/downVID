//! Accounts for sites that require a login.
//!
//! The user logs in to the site in an app window; the site's cookies are saved to a
//! `cookies.txt` file (Netscape format) per domain, passed to yt-dlp with `--cookies` when the URL
//! belongs to that domain. This module only holds the types and pure rules; I/O and the window
//! live in `dv-auth` and in the app.

use serde::{Deserialize, Serialize};
use specta::Type;

/// A saved account (one cookie file per domain).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// Registrable domain, e.g. "youtube.com".
    pub domain: String,
    pub cookie_count: u32,
    /// Last save (Unix milliseconds).
    #[specta(type = f64)]
    pub saved_at: i64,
}

/// Most common second-level public suffixes (a short list, not the full Public Suffix List):
/// for these the registrable domain has three labels (`bbc.co.uk`).
const SECOND_LEVEL: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "com.au", "net.au", "org.au", "co.jp", "ne.jp", "or.jp",
    "co.nz", "com.br", "com.mx", "com.ar", "com.tr", "co.in", "co.kr", "com.cn", "com.tw",
    "com.hk", "co.za",
];

/// Registrable domain of a URL or host: `https://www.youtube.com/watch?v=x` →
/// `youtube.com`, `music.youtube.com` → `youtube.com`, `www.bbc.co.uk` → `bbc.co.uk`.
/// `None` for IP addresses, `localhost`, hosts without a dot, or invalid hosts.
pub fn cookie_domain(url_or_host: &str) -> Option<String> {
    let rest = url_or_host.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, after)| after);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host
        .split(':')
        .next()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.starts_with('[')
        || !host.contains('.')
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        || host.split('.').any(str::is_empty)
    {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let last_two = labels[labels.len() - 2..].join(".");
    // A second-level public suffix (`co.uk`) needs a third label.
    let take = if SECOND_LEVEL.contains(&last_two.as_str()) {
        3
    } else {
        2
    };
    if labels.len() < take {
        return None;
    }
    Some(labels[labels.len() - take..].join("."))
}

/// True if two URLs belong to the same registrable domain (false if either has none).
pub fn same_site(a: &str, b: &str) -> bool {
    cookie_domain(a).is_some_and(|domain| cookie_domain(b) == Some(domain))
}

/// True if a cookie with this `domain` attribute (as the browser reports it, with or without a
/// leading dot) belongs to the registrable domain `domain`.
pub fn cookie_matches(cookie_domain_attr: &str, domain: &str) -> bool {
    let attr = cookie_domain_attr
        .trim_start_matches('.')
        .to_ascii_lowercase();
    attr == domain || attr.ends_with(&format!(".{domain}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_site_compares_registrable_domains() {
        assert!(same_site(
            "https://www.a.example/x",
            "https://cdn.a.example/v.mp4"
        ));
        assert!(!same_site(
            "https://www.a.example/x",
            "https://b.example/v.mp4"
        ));
        // Different sites under the same public suffix.
        assert!(!same_site("https://a.co.uk/x", "https://b.co.uk/v.mp4"));
        assert!(!same_site("http://127.0.0.1/x", "http://127.0.0.1/v.mp4"));
    }

    #[test]
    fn registrable_domains() {
        let d = |s: &str| cookie_domain(s);
        assert_eq!(
            d("https://www.youtube.com/watch?v=x").as_deref(),
            Some("youtube.com")
        );
        assert_eq!(d("music.youtube.com").as_deref(), Some("youtube.com"));
        assert_eq!(d("HTTPS://Vimeo.com:443/123").as_deref(), Some("vimeo.com"));
        assert_eq!(
            d("https://user:pw@www.bbc.co.uk/iplayer").as_deref(),
            Some("bbc.co.uk")
        );
        assert_eq!(
            d("https://www.nicovideo.jp/watch/sm9").as_deref(),
            Some("nicovideo.jp")
        );
        assert_eq!(d("example.com.").as_deref(), Some("example.com"));
        assert_eq!(d("co.uk"), None);
        assert_eq!(d("http://127.0.0.1:8080/x"), None);
        assert_eq!(d("http://[::1]/x"), None);
        assert_eq!(d("localhost"), None);
        assert_eq!(d(""), None);
        assert_eq!(d("https://exa mple.com"), None);
        assert_eq!(d("https://a..b.com"), None);
        assert_eq!(d("https://../etc/passwd"), None);
    }

    #[test]
    fn matching_cookies() {
        assert!(cookie_matches(".youtube.com", "youtube.com"));
        assert!(cookie_matches("youtube.com", "youtube.com"));
        assert!(cookie_matches("www.youtube.com", "youtube.com"));
        assert!(!cookie_matches(".google.com", "youtube.com"));
        assert!(!cookie_matches("notyoutube.com", "youtube.com"));
    }
}
