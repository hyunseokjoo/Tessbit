//! One client connection: the local authentication gate (`authenticate`), then
//! the provider call and the chunked relay of its response back to the client.
use super::{Finished, MAX_BODY, ProviderError, Relay, sse};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const AUTH_HEADER: &str = "x-tessbit-token";
const MAX_HEADERS: usize = 16 * 1024;
const UNAUTHORIZED: &[u8] =
    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 13\r\nConnection: close\r\n\r\nUnauthorized\n";
const BAD_REQUEST: &[u8] =
    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Request\n";
// Not a hexadecimal chunk size: marks a relayed body as failed mid-stream.
pub(crate) const INVALID_CHUNK: &[u8] = b"!\r\n";
const BAD_GATEWAY: &[u8] =
    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Gateway\n";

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
