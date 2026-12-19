//! The configured model provider: endpoint validation, and the one request
//! built from an authenticated local request.
use super::{MAX_BODY, ProviderResponse};

// These types intentionally have no Debug implementation: even a configured
// endpoint's path can contain a secret. Errors never retain untrusted values.
pub(crate) struct ModelProvider {
    pub(super) authority: String,
    pub(super) target: String,
    pub(super) tls: bool,
    pub(super) credential: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderError {
    Configuration,
    Request,
    Transport,
    Redirect,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::Configuration => "Invalid Gateway provider configuration",
            Self::Request => "Invalid Gateway provider request",
            Self::Transport => "Gateway provider exchange failed",
            Self::Redirect => "Gateway provider redirect refused",
        })
    }
}

impl std::error::Error for ProviderError {}

impl ModelProvider {
    pub(super) fn from_env() -> std::result::Result<Option<Self>, ProviderError> {
        use std::env::{VarError, var};
        let read = |name| match var(name) {
            Ok(value) => Ok(Some(value)),
            Err(VarError::NotPresent) => Ok(None),
            Err(VarError::NotUnicode(_)) => Err(ProviderError::Configuration),
        };
        match (
            read("TESSBIT_PROVIDER_ENDPOINT")?,
            read("TESSBIT_PROVIDER_TOKEN")?,
        ) {
            (None, None) => Ok(None),
            (Some(endpoint), Some(credential)) => Self::new(&endpoint, &credential).map(Some),
            _ => Err(ProviderError::Configuration),
        }
    }

    pub(crate) fn new(
        endpoint: &str,
        credential: &str,
    ) -> std::result::Result<Self, ProviderError> {
        let invalid = ProviderError::Configuration;
        // RFC 6750 b64token, with padding only at the end. Never trim secrets.
        let unpadded = credential.trim_end_matches('=');
        if unpadded.is_empty()
            || credential.len() > 4096
            || !unpadded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
            || endpoint.len() > 8192
            || !endpoint.bytes().all(|b| b.is_ascii_graphic())
            || endpoint.bytes().any(|b| b"@?#\\".contains(&b))
        {
            return Err(invalid);
        }
        let (tls, rest) = if let Some(rest) = endpoint.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = endpoint.strip_prefix("http://") {
            (false, rest)
        } else {
            return Err(invalid);
        };
        let (authority, target) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        // Accept a deliberately narrow endpoint grammar, not a general URL.
        // In particular, userinfo, queries, fragments and encoded hosts cannot
        // be interpreted differently by a later HTTP transport.
        let (host, port) = if authority.starts_with('[') {
            let end = authority.find(']').ok_or(invalid)?;
            authority[1..end]
                .parse::<std::net::Ipv6Addr>()
                .map_err(|_| invalid)?;
            (&authority[..=end], &authority[end + 1..])
        } else {
            let (host, port) = match authority.find(':') {
                Some(index) => (&authority[..index], &authority[index..]),
                None => (authority, ""),
            };
            if host.is_empty()
                || host.len() > 253
                || !host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                || (host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && host.parse::<std::net::Ipv4Addr>().is_err())
            {
                return Err(invalid);
            }
            (host, port)
        };
        let port = if port.is_empty() {
            if tls { 443 } else { 80 }
        } else {
            let digits = port.strip_prefix(':').ok_or(invalid)?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid);
            }
            digits.parse::<u16>().map_err(|_| invalid)?
        };
        if port == 0 {
            return Err(invalid);
        }
        if !tls {
            let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
            if !ip.is_ok_and(|ip| ip.is_loopback()) {
                return Err(invalid);
            }
        }
        // Require URI path characters and well-formed percent escapes.
        let mut path = target.bytes();
        while let Some(byte) = path.next() {
            if !(byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:/%".contains(&byte)) {
                return Err(invalid);
            }
            if byte == b'%'
                && !(path.next().is_some_and(|b| b.is_ascii_hexdigit())
                    && path.next().is_some_and(|b| b.is_ascii_hexdigit()))
            {
                return Err(invalid);
            }
        }
        Ok(Self {
            authority: format!("{host}:{port}"),
            target: target.to_owned(),
            tls,
            credential: credential.to_owned(),
        })
    }

    // Called only after the local authentication gate. No local request header,
    // path, method or JSON field participates in routing or authentication.
    pub(crate) fn prepare(
        &self,
        authenticated: &[u8],
    ) -> std::result::Result<ProviderRequest<'_>, ProviderError> {
        let offset = authenticated
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .ok_or(ProviderError::Request)?
            + 4;
        let body = &authenticated[offset..];
        if body.len() > MAX_BODY {
            return Err(ProviderError::Request);
        }
        validate_stream_flag(body)?;
        let mut bytes = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.target, self.authority, self.credential, body.len()
        )
        .into_bytes();
        let body_offset = bytes.len();
        bytes.extend_from_slice(body);
        Ok(ProviderRequest {
            provider: self,
            bytes,
            body_offset,
        })
    }
}

pub(crate) struct ProviderRequest<'a> {
    pub(super) provider: &'a ModelProvider,
    pub(super) bytes: Vec<u8>,
    pub(super) body_offset: usize,
}

impl ProviderRequest<'_> {
    #[cfg(test)]
    pub(crate) fn wire_parts(&self) -> (&str, bool, &[u8]) {
        (&self.provider.authority, self.provider.tls, &self.bytes)
    }

    // Only this prepared value reaches transport; no local headers or routing.
    pub(crate) fn send_once(
        self,
        exchange: impl FnOnce(&Self) -> std::result::Result<ProviderResponse, ()>,
    ) -> std::result::Result<ProviderResponse, ProviderError> {
        let response = exchange(&self).map_err(|_| ProviderError::Transport)?;
        if (300..400).contains(&response.status) {
            return Err(ProviderError::Redirect);
        }
        if !(200..600).contains(&response.status) {
            return Err(ProviderError::Transport);
        }
        Ok(response)
    }
}

// Inspect only the streaming switch and retain the original JSON bytes. Reject
// duplicate or non-boolean stream keys rather than letting provider parsers disagree.
fn validate_stream_flag(body: &[u8]) -> std::result::Result<(), ProviderError> {
    use serde::de::{self, IgnoredAny, MapAccess, Visitor};
    struct StreamFlag;
    impl<'de> Visitor<'de> for StreamFlag {
        type Value = ();
        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("a model request object")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<(), M::Error> {
            let mut seen = false;
            while let Some(key) = map.next_key::<String>()? {
                if key == "stream" {
                    map.next_value::<bool>()?;
                    if seen {
                        return Err(de::Error::custom("duplicate stream key"));
                    }
                    seen = true;
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }
    let mut json = serde_json::Deserializer::from_slice(body);
    serde::Deserializer::deserialize_map(&mut json, StreamFlag)
        .and_then(|()| json.end())
        .map_err(|_| ProviderError::Request)
}
