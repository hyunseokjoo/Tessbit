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
const ACCEPTED: &[u8] =
    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

pub fn run(address: SocketAddr, out: &mut impl Write) -> Result<()> {
    if !address.ip().is_loopback() {
        return Err("Gateway listen address must be loopback".into());
    }
    let token = std::env::var("TESSBIT_GATEWAY_TOKEN").ok();
    let listener = TcpListener::bind(address)?;
    writeln!(out, "Gateway listening on {}", listener.local_addr()?)?;
    out.flush()?;
    for connection in listener.incoming() {
        let mut connection = connection?;
        // The CLI's handler is a no-op until upstream routing is implemented.
        serve_connection(&mut connection, token.as_deref(), &mut |_| {});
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
