use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    time::{Duration, Instant, SystemTime},
};
use tessbit::{Result, Workspace};

#[path = "gateway/sse.rs"]
mod sse;
#[path = "gateway/transport.rs"]
mod transport;
pub(crate) use transport::Transport;

const AUTH_HEADER: &str = "x-tessbit-token";
const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const UNAUTHORIZED: &[u8] =
    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 13\r\nConnection: close\r\n\r\nUnauthorized\n";
const BAD_REQUEST: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Request\n";
// Not a hexadecimal chunk size: marks a relayed body as failed mid-stream.
pub(crate) const INVALID_CHUNK: &[u8] = b"!\r\n";
const BAD_GATEWAY: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Gateway\n";

pub fn run(address: SocketAddr, workspace: Option<Workspace>, out: &mut impl Write) -> Result<()> {
    if !address.ip().is_loopback() {
        return Err("Gateway listen address must be loopback".into());
    }
    let token = std::env::var("TESSBIT_GATEWAY_TOKEN").ok();
    let provider = ModelProvider::from_env()?;
    let transport = Transport::new()?;
    let listener = TcpListener::bind(address)?;
    writeln!(out, "Gateway listening on {}", listener.local_addr()?)?;
    out.flush()?;
    let origin = Instant::now();
    // Local request ids stay unique across Gateway restarts in one scope.
    let session = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for (number, connection) in listener.incoming().enumerate() {
        let mut connection = connection?;
        let finished = serve_connection(
            &mut connection,
            token.as_deref(),
            &|| origin.elapsed(),
            &mut |request| {
                provider
                    .as_ref()
                    .ok_or(ProviderError::Configuration)?
                    .prepare(request)?
                    .send_once(|prepared| transport.exchange(prepared))
            },
        );
        // The response is complete before recording, so a failure here cannot
        // change it. Statistics are best effort and never stop the listener.
        drop(connection);
        if let (Some(finished), Some(workspace)) = (finished, &workspace) {
            let id = format!("{}-{session:x}-{number}", std::process::id());
            if let Err(err) = record(workspace, &id, finished) {
                eprintln!("tessbit: statistics unavailable: {err}");
            }
        }
    }
    Ok(())
}

pub(crate) fn record(workspace: &Workspace, id: &str, finished: Finished) -> Result<bool> {
    futures_executor::block_on(workspace.record_gateway_request(
        id,
        finished.relay.label(),
        finished.status,
        millis(finished.total),
        finished.first_text.map(millis),
    ))
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// How a request that reached the provider ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relay {
    Completed,
    UpstreamFailed,
    ClientGone,
}

impl Relay {
    fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::UpstreamFailed => "upstream_failed",
            Self::ClientGone => "client_gone",
        }
    }
}

/// One provider request: how it ended, the upstream status if a response head
/// arrived, and the times from the authenticated request to the end and to the
/// first output text (None when no text arrived).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Finished {
    pub(crate) relay: Relay,
    pub(crate) status: Option<u16>,
    pub(crate) total: Duration,
    pub(crate) first_text: Option<Duration>,
}

// The handler receives only a complete, authenticated request, without the local
// credential. All socket requests enter through this gate. Returns None when no
// provider request was made. `clock` is monotonic; only differences are used.
pub(crate) fn serve_connection(
    connection: &mut TcpStream,
    token: Option<&str>,
    clock: &dyn Fn() -> Duration,
    handler: &mut impl FnMut(&[u8]) -> std::result::Result<ProviderResponse, ProviderError>,
) -> Option<Finished> {
    // Request failures never escape into diagnostics or stop the listener.
    if connection
        .set_read_timeout(Some(Duration::from_secs(2)))
        .is_err()
        || connection
            .set_write_timeout(Some(Duration::from_secs(2)))
            .is_err()
        // Each relayed chunk must leave immediately, not wait for a delayed ACK.
        || connection.set_nodelay(true).is_err()
    {
        return None;
    }
    let request = match authenticate(connection, token) {
        Ok(request) => request,
        Err(failure) => {
            let _ = connection.write_all(failure);
            return None;
        }
    };
    let started = clock();
    let (relay, status, first_text) = match handler(&request) {
        Ok(response) => {
            let status = response.status;
            let (relay, first_text) = response.relay(connection, clock);
            (relay, Some(status), first_text)
        }
        Err(error) => {
            let _ = connection.write_all(match error {
                ProviderError::Request => BAD_REQUEST,
                _ => BAD_GATEWAY,
            });
            match error {
                ProviderError::Request | ProviderError::Configuration => return None,
                ProviderError::Transport | ProviderError::Redirect => {
                    (Relay::UpstreamFailed, None, None)
                }
            }
        }
    };
    Some(Finished {
        relay,
        status,
        total: clock().saturating_sub(started),
        first_text: first_text.map(|at| at.saturating_sub(started)),
    })
}

pub(crate) struct ProviderResponse {
    pub(crate) status: u16,
    pub(crate) body: Box<dyn Read>,
}

impl std::fmt::Debug for ProviderResponse {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("ProviderResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl ProviderResponse {
    // Send the status first, then each upstream read as one HTTP chunk as soon
    // as it arrives. Read boundaries are not SSE event boundaries; the bytes are
    // never parsed, joined or split here.
    //
    // An upstream failure after the status line can only close the connection;
    // the missing final chunk marks the response incomplete. When the client is
    // gone, returning drops the upstream body, which closes that connection and
    // stops the provider stream. Neither case is retried.
    // ponytail: a disconnect is noticed on the next write, so an upstream that is
    // silent stays open until it sends a byte (providers ping every few seconds).
    // Watching the client socket while reading needs an async transport.
    //
    // Also returns the clock time at which the first output text arrived.
    fn relay(
        mut self,
        connection: &mut impl Write,
        clock: &dyn Fn() -> Duration,
    ) -> (Relay, Option<Duration>) {
        let gone = |result: std::io::Result<()>| match result {
            Ok(()) => (Relay::Completed, None),
            Err(_) => (Relay::ClientGone, None),
        };
        // RFC 9110 forbids a body on 204. A 304 never reaches relay.
        if self.status == 204 {
            return gone(
                connection.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"),
            );
        }
        let head = format!(
            "HTTP/1.1 {} Upstream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            self.status
        );
        if connection.write_all(head.as_bytes()).is_err() {
            return (Relay::ClientGone, None);
        }
        let mut watch = sse::FirstText::default();
        let mut first_text = None;
        let mut buffer = vec![0; 16 * 1024];
        let mut chunk = Vec::with_capacity(buffer.len() + 16);
        loop {
            let length = match self.body.read(&mut buffer) {
                Ok(length) => length,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    // With Connection: close, Node's fetch (undici) accepts a
                    // chunked body cut at a chunk boundary as complete. An
                    // invalid chunk-size line makes every client report an error.
                    let _ = connection.write_all(INVALID_CHUNK);
                    return (Relay::UpstreamFailed, first_text);
                }
            };
            // Arrival time, before the chunk is written to the client.
            if watch.feed(&buffer[..length]) {
                first_text = Some(clock());
            }
            // A zero-length read writes the terminating chunk.
            chunk.clear();
            let _ = write!(chunk, "{length:x}\r\n");
            chunk.extend_from_slice(&buffer[..length]);
            chunk.extend_from_slice(b"\r\n");
            if connection.write_all(&chunk).is_err() {
                return (Relay::ClientGone, first_text);
            }
            if length == 0 {
                return (Relay::Completed, first_text);
            }
        }
    }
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
    provider: &'a ModelProvider,
    bytes: Vec<u8>,
    body_offset: usize,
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
