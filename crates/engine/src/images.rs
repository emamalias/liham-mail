//! Pictures from the internet, fetched only after the reader asked for them.
//!
//! Requests carry no cookies, no referrer and a generic user agent, and can't
//! be aimed at machines on the local network.

use anyhow::{Result, bail};
use futures::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

const MAX_IMAGE: usize = 8 * 1024 * 1024;

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4() {
                return is_public(IpAddr::V4(v4));
            }
            let s = v6.segments();
            // NAT64 hides an IPv4 address in the last 32 bits.
            if s[0] == 0x64 && s[1] == 0xff9b {
                return is_public(IpAddr::V4(std::net::Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8)));
            }
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || v6.is_unique_local() || v6.is_unicast_link_local())
        }
    }
}

struct PublicOnly;
impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let ok: Vec<SocketAddr> = found.filter(|a| is_public(a.ip())).collect();
            if ok.is_empty() {
                return Err("address is not on the public internet".into());
            }
            Ok(Box::new(ok.into_iter()) as Addrs)
        })
    }
}

/// Literal addresses never reach the resolver, so they are checked here.
fn allowed(url: &reqwest::Url) -> bool {
    let host_ok = match url.host() {
        Some(url::Host::Ipv4(ip)) => is_public(ip.into()),
        Some(url::Host::Ipv6(ip)) => is_public(ip.into()),
        Some(url::Host::Domain(d)) => d != "localhost" && !d.ends_with(".localhost"),
        None => false,
    };
    host_ok && url.scheme() == "https"
}

static CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    let tls = crate::net::tls_config().map_err(|e| e.to_string())?;
    reqwest::Client::builder()
        .tls_backend_preconfigured((*tls).clone())
        .dns_resolver(Arc::new(PublicOnly))
        .redirect(reqwest::redirect::Policy::custom(|a| if a.previous().len() >= 5 || !allowed(a.url()) { a.stop() } else { a.follow() }))
        .referer(false)
        .no_proxy()
        .user_agent("Mozilla/5.0")
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .pool_idle_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
});

pub(crate) fn client() -> Result<reqwest::Client> {
    CLIENT.clone().map_err(|e| anyhow::anyhow!(e))
}

pub async fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut url = reqwest::Url::parse(url)?;
    // Plain http would show anyone on the network what is being read.
    if url.scheme() == "http" {
        url.set_scheme("https").ok();
    }
    if !allowed(&url) {
        bail!("blocked address");
    }
    let res = client()?.get(url).header("accept", "image/*").send().await?.error_for_status()?;
    let kind = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !kind.starts_with("image/") {
        bail!("not an image");
    }
    let mut out = Vec::new();
    let mut body = res.bytes_stream();
    while let Some(chunk) = body.next().await {
        out.extend_from_slice(&chunk?);
        if out.len() > MAX_IMAGE {
            bail!("image is too large");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses_are_refused() {
        for bad in [
            "https://127.0.0.1/a",
            "https://192.168.1.1/",
            "https://10.0.0.5/",
            "https://169.254.169.254/latest",
            "https://[::1]/",
            "https://[::ffff:192.168.1.1]/",
            "https://[fd00::1]/",
            "https://localhost/",
            "https://100.64.0.1/",
            "http://example.com/",
            "https://2130706433/",
            "https://[64:ff9b::7f00:1]/",
            "https://0.0.0.0/",
        ] {
            assert!(!allowed(&reqwest::Url::parse(bad).unwrap()), "{bad}");
        }
        assert!(allowed(&reqwest::Url::parse("https://example.com/a.png").unwrap()));
        assert!(allowed(&reqwest::Url::parse("https://93.184.216.34/a.png").unwrap()));
    }

    #[tokio::test]
    async fn names_that_point_home_are_refused() {
        assert!(PublicOnly.resolve("localhost".parse().unwrap()).await.is_err());
    }
}
