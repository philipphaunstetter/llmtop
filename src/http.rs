//! Bounded, read-only HTTP transport shared by monitoring and discovery.
use anyhow::{Context, Result, ensure};
use reqwest::{
    Url,
    blocking::{Client, Response},
    header::HeaderValue,
    redirect::Policy,
};
use std::{io::Read, net::IpAddr, path::Path, time::Duration};

pub const METRICS_BYTES: usize = 8 * 1024 * 1024;
pub const JSON_BYTES: usize = 1024 * 1024;

pub fn client(timeout: Duration) -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("llmtop/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .redirect(Policy::none())
        .no_proxy()
        .build()?)
}

pub fn read_bounded(reader: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "input exceeded {limit} bytes");
    Ok(bytes)
}

pub fn body(response: Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response.content_length().is_none_or(|n| n <= limit as u64),
        "HTTP response exceeded {limit} bytes"
    );
    read_bounded(response, limit)
}

pub fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn bearer(url: &Url, key: &str) -> Result<HeaderValue> {
    ensure!(
        url.scheme() == "https" || url.host_str().is_some_and(is_loopback),
        "API keys require HTTPS for non-loopback endpoints"
    );
    let mut value = HeaderValue::from_str(&format!("Bearer {key}"))
        .map_err(|_| anyhow::anyhow!("API key contains invalid HTTP header characters"))?;
    value.set_sensitive(true);
    Ok(value)
}

pub fn read_key(path: &Path) -> Result<String> {
    let bytes =
        read_bounded(std::fs::File::open(path)?, 16 * 1024).context("cannot read API key file")?;
    let key = std::str::from_utf8(&bytes)
        .context("API key file must contain UTF-8 text")?
        .trim();
    ensure!(
        !key.is_empty() && !key.contains('\0'),
        "API key file must contain a nonempty key"
    );
    Ok(key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_are_enforced_while_reading() {
        assert_eq!(read_bounded(&b"abcd"[..], 4).unwrap(), b"abcd");
        assert!(read_bounded(std::io::repeat(b'a'), 4).is_err());
    }

    #[test]
    fn bearer_is_sensitive_and_requires_safe_transport() {
        for url in [
            "https://example.com",
            "http://127.0.0.1:8000",
            "http://[::1]:8000",
        ] {
            assert!(
                bearer(&Url::parse(url).unwrap(), "test-only")
                    .unwrap()
                    .is_sensitive()
            );
        }
        assert!(bearer(&Url::parse("http://example.com").unwrap(), "test-only").is_err());
    }
}
