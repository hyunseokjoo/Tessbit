use super::{ProviderError, ProviderRequest, ProviderResponse};
use reqwest::{blocking::Client, redirect, retry};
use std::time::Duration;

pub(crate) struct Transport(Client);

// Non-streaming model calls can run for minutes (Anthropic allows 10). A shorter
// limit returns 502 after the provider has done and billed the work, and client
// SDKs retry 502, so one prompt would be billed twice. The limit covers waiting
// for the response head and then each body read, so a long stream is not cut.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(600);

impl Transport {
    pub(crate) fn new() -> Result<Self, ProviderError> {
        Self::builder(UPSTREAM_TIMEOUT)
            .build()
            .map(Self)
            .map_err(|_| ProviderError::Transport)
    }

    fn builder(total: Duration) -> reqwest::blocking::ClientBuilder {
        Client::builder()
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .no_proxy()
            .http1_only()
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(5))
            .timeout(total)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .danger_accept_invalid_certs(false)
            .danger_accept_invalid_hostnames(false)
    }

    pub(crate) fn exchange(&self, request: &ProviderRequest<'_>) -> Result<ProviderResponse, ()> {
        let provider = request.provider;
        let scheme = if provider.tls { "https" } else { "http" };
        let url = format!("{scheme}://{}{}", provider.authority, provider.target);
        let url = reqwest::Url::parse(&url).map_err(|_| ())?;
        // URL parsers normalize dot segments, including percent-encoded dots.
        // Refuse such a change rather than send to a different configured path.
        if url.path() != provider.target {
            return Err(());
        }
        let response = self
            .0
            .post(url)
            .bearer_auth(&provider.credential)
            .header("Content-Type", "application/json")
            .header("Connection", "close")
            .body(request.bytes[request.body_offset..].to_vec())
            .send()
            .map_err(|_| ())?;
        let status = response.status().as_u16();
        // Refuse redirects at the boundary before reading any redirect body.
        if (300..400).contains(&status) {
            return Ok(ProviderResponse {
                status,
                body: Box::new(std::io::empty()),
            });
        }
        // No error_for_status(), text conversion, decompression or JSON parsing.
        // The body is read only while relaying, so nothing is buffered here.
        Ok(ProviderResponse {
            status,
            body: Box::new(response),
        })
    }
}

#[cfg(test)]
#[path = "tls_tests.rs"]
mod tests;
