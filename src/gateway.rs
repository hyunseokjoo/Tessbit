use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    time::Duration,
};
use tessbit::Result;

const AUTH_HEADER: &str = "x-tessbit-token";
const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const UNAUTHORIZED: &[u8] =
    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 13\r\nConnection: close\r\n\r\nUnauthorized\n";
const BAD_REQUEST: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Request\n";
const ACCEPTED: &[u8] = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";

pub fn run(address: SocketAddr, out: &mut impl Write) -> Result<()> {
    if !address.ip().is_loopback() {
        return Err("Gateway listen address must be loopback".into());
    }
    let token = std::env::var("TESSBIT_GATEWAY_TOKEN").ok();
    let provider = ModelProvider::from_env()?;
    let listener = TcpListener::bind(address)?;
    writeln!(out, "Gateway listening on {}", listener.local_addr()?)?;
    out.flush()?;
    for connection in listener.incoming() {
        let mut connection = connection?;
        // TB-27 will connect the prepared request to a transport and relay its
        // response. The CLI currently returns 204 without provider I/O.
        serve_connection(&mut connection, token.as_deref(), &mut |request| {
            if let Some(provider) = &provider {
                let _ = provider.prepare(request);
            }
        });
    }
    Ok(())
}

// The handler receives only a complete, authenticated request, without the local
// credential. All socket requests enter through this gate.
pub(crate) fn serve_connection(
    connection: &mut TcpStream,
    token: Option<&str>,
    handler: &mut impl FnMut(&[u8]),
) {
    // Request failures never escape into diagnostics or stop the listener.
    if connection
        .set_read_timeout(Some(Duration::from_secs(2)))
        .is_err()
        || connection
            .set_write_timeout(Some(Duration::from_secs(2)))
            .is_err()
    {
        return;
    }
    let response = match authenticate(connection, token) {
        Ok(request) => {
            handler(&request);
            ACCEPTED
        }
        Err(response) => response,
    };
    let _ = connection.write_all(response);
}

fn token_is_valid(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic() && b != b',')
}

fn header_name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn authenticate(
    connection: &mut TcpStream,
    configured: Option<&str>,
) -> std::result::Result<Vec<u8>, &'static [u8]> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == MAX_HEADERS {
            return Err(BAD_REQUEST);
        }
        let mut byte = [0];
        connection.read_exact(&mut byte).map_err(|_| BAD_REQUEST)?;
        head.push(byte[0]);
    }
    let configured = configured
        .filter(|token| token_is_valid(token))
        .ok_or(UNAUTHORIZED)?;
    let text = std::str::from_utf8(&head).map_err(|_| BAD_REQUEST)?;
    let mut lines = text[..text.len() - 4].split("\r\n");
    let start = lines.next().ok_or(BAD_REQUEST)?;
    let parts: Vec<_> = start.split(' ').collect();
    if parts.len() != 3
        || !header_name_is_valid(parts[0])
        || !parts[1].starts_with('/')
        || !parts[1].bytes().all(|b| b.is_ascii_graphic())
        || parts[2] != "HTTP/1.1"
    {
        return Err(BAD_REQUEST);
    }
    let mut request = format!("{start}\r\n").into_bytes();
    let mut supplied = None;
    let mut length = None;
    let mut host = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(BAD_REQUEST)?;
        if !header_name_is_valid(name)
            || !value
                .bytes()
                .all(|b| b == b'\t' || (b' '..=b'~').contains(&b))
        {
            return Err(BAD_REQUEST);
        }
        let value = value.trim_matches([' ', '\t']);
        if name.eq_ignore_ascii_case(AUTH_HEADER) {
            if supplied.replace(value).is_some() || !token_is_valid(value) {
                return Err(UNAUTHORIZED);
            }
            continue;
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(BAD_REQUEST);
            }
            length = Some(value.parse::<usize>().map_err(|_| BAD_REQUEST)?);
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(BAD_REQUEST);
        }
        if name.eq_ignore_ascii_case("host") {
            if host || value.is_empty() {
                return Err(BAD_REQUEST);
            }
            host = true;
        }
        request.extend_from_slice(line.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    if supplied != Some(configured) {
        return Err(UNAUTHORIZED);
    }
    let length = length.unwrap_or(0);
    if !host || length > MAX_BODY {
        return Err(BAD_REQUEST);
    }
    request.extend_from_slice(b"\r\n");
    let offset = request.len();
    request.resize(offset + length, 0);
    connection
        .read_exact(&mut request[offset..])
        .map_err(|_| BAD_REQUEST)?;
    Ok(request)
}

// These types intentionally have no Debug implementation: even a configured
// endpoint's path can contain a secret. Errors never retain untrusted values.
pub(crate) struct ModelProvider {
    authority: String,
    target: String,
    tls: bool,
    credential: String,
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
    fn from_env() -> std::result::Result<Option<Self>, ProviderError> {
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
        let mut bytes = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.target, self.authority, self.credential, body.len()
        )
        .into_bytes();
        bytes.extend_from_slice(body);
        Ok(ProviderRequest {
            provider: self,
            bytes,
        })
    }
}

pub(crate) struct ProviderRequest<'a> {
    provider: &'a ModelProvider,
    bytes: Vec<u8>,
}

impl ProviderRequest<'_> {
    // TB-27's transport must do exactly one HTTP exchange (with TLS when true),
    // without proxies, redirects or retries. It receives only the configured
    // authority and freshly constructed wire request. This boundary owns the
    // status policy; Location is never accepted as a second destination.
    #[allow(dead_code)] // Production transport/response relay belongs to TB-27.
    pub(crate) fn send_once(
        self,
        exchange: impl FnOnce(&str, bool, &[u8]) -> std::result::Result<u16, ()>,
    ) -> std::result::Result<u16, ProviderError> {
        let status = exchange(&self.provider.authority, self.provider.tls, &self.bytes)
            .map_err(|_| ProviderError::Transport)?;
        if (300..400).contains(&status) {
            return Err(ProviderError::Redirect);
        }
        if !(100..600).contains(&status) {
            return Err(ProviderError::Transport);
        }
        Ok(status)
    }
}
