//! An instance's origin: the one place a bearer token may be sent.

use url::{Host, Url};

/// `https://host[:port]` (or `http` for a loopback host, so a local stack
/// works), normalized: no path, query, userinfo or default port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin(String);

impl Origin {
    /// Read an instance address; `None` unless it is an `https` address (or
    /// an `http` one on a loopback host) with no userinfo. A bare host name
    /// means `https`.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let with_scheme = if value.contains("://") {
            value.to_owned()
        } else {
            format!("https://{value}")
        };
        let url = Url::parse(&with_scheme).ok()?;
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let allowed = match url.scheme() {
            "https" => url.host().is_some(),
            "http" => url.host().is_some_and(|host| is_loopback(&host)),
            _ => false,
        };
        allowed.then(|| Self(url.origin().ascii_serialization()))
    }

    /// The origin, `scheme://host[:port]`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `host[:port]`, for messages.
    pub fn host(&self) -> String {
        host_of(&self.0)
    }

    /// Whether `url` is on this origin.
    pub fn contains(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|url| url.origin().ascii_serialization() == self.0)
    }
}

/// `host[:port]` of any URL, for messages; the text itself when it isn't one.
pub fn host_of(url: &str) -> String {
    match Url::parse(url) {
        Ok(url) => match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            _ => url.as_str().to_owned(),
        },
        Err(_) => url.to_owned(),
    }
}

fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
        Host::Domain(domain) => *domain == "localhost",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_addresses_are_normalized_to_their_origin() {
        for (given, origin) in [
            ("https://app.example.com", "https://app.example.com"),
            ("https://app.example.com/", "https://app.example.com"),
            ("app.example.com", "https://app.example.com"),
            (
                "https://app.example.com:443/x?y=1#z",
                "https://app.example.com",
            ),
            (
                "https://app.example.com:8443",
                "https://app.example.com:8443",
            ),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://localhost:3000/", "http://localhost:3000"),
        ] {
            assert_eq!(Origin::parse(given).unwrap().as_str(), origin, "{given}");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        for bad in [
            "",
            "http://app.example.com",
            "ftp://app.example.com",
            "https://user:pw@app.example.com",
            "https://",
            "http://10.0.0.1",
        ] {
            assert!(Origin::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_the_same_origin_is_contained() {
        let origin = Origin::parse("https://app.example.com").unwrap();
        assert!(origin.contains("https://app.example.com/oauth2/token"));
        for other in [
            "https://evil.example.com/oauth2/token",
            "http://app.example.com/x",
            "https://app.example.com:8443/x",
            "https://app.example.com.evil.example/x",
            "not a url",
        ] {
            assert!(!origin.contains(other), "{other}");
        }
        assert_eq!(origin.host(), "app.example.com");
    }
}
