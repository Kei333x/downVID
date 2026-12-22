//! Addresses in log lines.

/// Shortens every address in `text` to scheme and host: the rest (path, query, user name and
/// password) can grant access to the video or to an account.
pub(crate) fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, address) = rest.split_at(at + 3);
        out.push_str(before);
        let end = address
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(address.len());
        let (address, after) = address.split_at(end);
        let authority = address.split(['/', '?', '#', '\\']).next().unwrap_or("");
        // Without the port: in a malformed address what follows `:` may be a password.
        let host = authority.rsplit('@').next().unwrap_or("");
        let host = host.split(':').next().unwrap_or("");
        out.push_str(host);
        if address.len() > host.len() {
            out.push_str("/…");
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::redact_urls;

    #[test]
    fn only_scheme_and_host_stay() {
        for (text, expected) in [
            ("no address: a/b?c", "no address: a/b?c"),
            ("https://a.example", "https://a.example"),
            (
                "ERROR: [x] https://a.example/v.mp4?sig=S (caused by 'http://b.example:80/k')",
                "ERROR: [x] https://a.example/… (caused by 'http://b.example/…')",
            ),
            (
                "rtmp://me:pass@c.example/live now",
                "rtmp://c.example/… now",
            ),
            (
                "https://a.example?u=https://b.example/k",
                "https://a.example/…",
            ),
            ("https://me:pa/ss@d.example/v", "https://me/…"),
            ("://", "://"),
        ] {
            assert_eq!(redact_urls(text), expected);
        }
    }
}
