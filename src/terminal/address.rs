//! Web addresses from terminal output that the default browser may receive.
//! The text is untrusted. Anything but a plain `http` or `https` address with
//! a host is refused rather than repaired, because another scheme or a
//! malformed address could start a program. The link detector and the
//! browser handoff both check addresses here.

/// The longest address that opens.
pub const MAX_URL: usize = 4096;

/// Characters that never appear in an address Pirogue opens.
fn bad(c: char) -> bool {
    c.is_whitespace()
        || crate::files::unsafe_char(c)
        || matches!(c, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '}' | '|')
}

/// The part after `http://` or `https://`, matched without regard to case.
fn after_scheme(url: &str) -> Option<&str> {
    let bytes = url.as_bytes();
    ["https://", "http://"].into_iter().find_map(|scheme| {
        let n = scheme.len();
        (bytes.len() >= n && bytes[..n].eq_ignore_ascii_case(scheme.as_bytes())).then(|| &url[n..])
    })
}

/// The host of a web address, without any user name or port.
pub fn host(url: &str) -> Option<&str> {
    let authority = after_scheme(url)?.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host.strip_prefix('[') {
        // An IPv6 literal keeps its colons.
        Some(v6) => v6.split_once(']').map(|(inside, _)| inside)?,
        None => host.split(':').next()?,
    };
    (!host.is_empty()).then_some(host)
}

/// `url` if the default browser may receive it.
pub fn web(url: &str) -> Option<&str> {
    (url.len() <= MAX_URL && host(url).is_some() && !url.chars().any(bad)).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_addresses_with_a_host_pass() {
        for url in [
            "https://example.com",
            "HTTP://Example.com/a?b#c",
            "https://user@a.example/",
            "http://[::1]:8080/x",
            "https://\u{4f8b}\u{3048}.jp/\u{30d1}\u{30b9}",
            "http://\u{4f8b}.jp",
        ] {
            assert_eq!(web(url), Some(url), "{url}");
        }
        let long = format!("https://a.example/{}", "x".repeat(MAX_URL));
        for url in [
            "",
            "https://",
            "http:///C:/Windows/notepad.exe",
            "https://user@",
            "https://user@/x",
            "https://:80/x",
            "http://[]/x",
            "http://\\\\server\\share",
            " https://example.com",
            "file:///C:/Windows/notepad.exe",
            "javascript:alert(1)",
            "ms-settings:",
            "https://a b",
            "https://a\nb",
            "https://a\u{202e}b",
            "https://a\"b",
            "https://a.example/<x>",
            long.as_str(),
        ] {
            assert_eq!(web(url), None, "{url:?}");
        }
        assert_eq!(
            host("https://evil@good.example:443/p"),
            Some("good.example")
        );
    }
}
