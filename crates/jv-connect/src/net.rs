//! The two HTTP clients and the rules about addresses: https everywhere, plain http only to this
//! computer, no redirects (they could carry a sign-in to another place), answers of limited size.

use anyhow::{Result, anyhow, bail};
use futures::StreamExt;
use std::net::IpAddr;
use std::time::Duration;
use url::{Host, Url};

#[derive(Clone)]
pub struct Http {
    remote: reqwest::Client,
    local: reqwest::Client,
}

impl Http {
    pub fn new() -> Result<Self> {
        let b = || {
            reqwest::Client::builder()
                .user_agent(concat!("Assistant-JV/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
        };
        Ok(Self {
            remote: b().https_only(true).build()?,
            local: b().no_proxy().build()?,
        })
    }
    pub fn for_url(&self, url: &Url) -> &reqwest::Client {
        if is_loopback(url) {
            &self.local
        } else {
            &self.remote
        }
    }
}

pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(a)) => a.is_loopback(),
        Some(Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    }
}

/// An address the person typed.
pub fn check_typed(raw: &str) -> Result<Url> {
    let raw = raw.trim();
    let raw = match raw.split_once("://") {
        Some((s, rest))
            if s.eq_ignore_ascii_case("webcal") || s.eq_ignore_ascii_case("webcals") =>
        {
            format!("https://{rest}")
        }
        Some(_) => raw.to_string(),
        None => format!("https://{raw}"),
    };
    let mut url = Url::parse(&raw).map_err(|_| {
        anyhow!("That does not look like a web address. It should start with https://")
    })?;
    if url.host().is_none() || !(url.scheme() == "https" || url.scheme() == "http") {
        bail!("That does not look like a web address. It should start with https://");
    }
    if url.scheme() == "http" && !is_loopback(&url) {
        bail!("That address is not protected. Please use the one that starts with https://");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!(
            "Please remove the name and password from the address. You will sign in in your browser."
        );
    }
    url.set_fragment(None);
    Ok(url)
}

/// An address that a server told us, while connecting to `base`. It must not lead into this
/// computer or the home network unless the person's own address is there already.
pub fn check_told(raw: &str, base: &Url) -> Result<Url> {
    let bad = || anyhow!("The service gave me an address I do not trust, so I stopped.");
    let url = Url::parse(raw).map_err(|_| bad())?;
    if url.origin() == base.origin() {
        return Ok(url);
    }
    let private = match url.host() {
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local")
        }
        Some(Host::Ipv4(a)) => private_ip(IpAddr::V4(a)),
        Some(Host::Ipv6(a)) => private_ip(IpAddr::V6(a)),
        None => return Err(bad()),
    };
    let ok = if is_loopback(base) {
        url.scheme() == "https" || (url.scheme() == "http" && is_loopback(&url))
    } else {
        url.scheme() == "https" && !private
    };
    if ok && url.username().is_empty() && url.password().is_none() {
        Ok(url)
    } else {
        Err(bad())
    }
}

fn private_ip(a: IpAddr) -> bool {
    match a {
        IpAddr::V4(a) => {
            a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified()
        }
        IpAddr::V6(a) => {
            a.is_loopback()
                || a.is_unspecified()
                || (a.segments()[0] & 0xfe00) == 0xfc00
                || (a.segments()[0] & 0xffc0) == 0xfe80
                || a.to_ipv4_mapped()
                    .is_some_and(|m| private_ip(IpAddr::V4(m)))
        }
    }
}

pub const TOO_LARGE: &str = "the answer was too large for me";

/// Read a body, giving up as soon as it is larger than `max`.
pub async fn body(resp: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    if resp.content_length().is_some_and(|n| n > max as u64) {
        bail!(TOO_LARGE);
    }
    let mut out = vec![];
    let mut s = resp.bytes_stream();
    while let Some(chunk) = s.next().await {
        let chunk = chunk.map_err(|_| anyhow!("the connection broke off"))?;
        if out.len() + chunk.len() > max {
            bail!(TOO_LARGE);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses() {
        assert_eq!(
            check_typed("mcp.example.com/mcp#x").unwrap().as_str(),
            "https://mcp.example.com/mcp"
        );
        assert_eq!(
            check_typed("webcal://cal.example.com/a").unwrap().scheme(),
            "https"
        );
        assert!(check_typed("http://127.0.0.1:9/mcp").is_ok());
        for bad in [
            "http://example.com",
            "ftp://example.com/x",
            "file:///etc/passwd",
            "https://a:b@example.com",
            "",
            "http://127.0.0.1.example.com",
        ] {
            assert!(check_typed(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn told_addresses_cannot_reach_into_the_home_network() {
        let base = Url::parse("https://mcp.example.com/mcp").unwrap();
        assert!(check_told("https://login.example.net/token", &base).is_ok());
        for bad in [
            "http://login.example.net",
            "https://localhost/x",
            "https://192.168.1.1/",
            "https://[::1]/",
            "https://[::ffff:10.0.0.1]/",
            "https://169.254.169.254/",
            "https://printer.local/",
            "javascript:alert(1)",
        ] {
            assert!(check_told(bad, &base).is_err(), "{bad}");
        }
    }
}
