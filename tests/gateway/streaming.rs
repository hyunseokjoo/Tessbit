use super::forwarding::dechunk;
use super::*;
use std::sync::mpsc;

const STREAM_BODY: &str = r#"{"model":"synthetic-model-TB28","stream":true,"messages":[{"role":"user","content":"synthetic-private-body-TB28"}]}"#;
const FIRST: &[u8] = b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n";
// Network writes that are not event boundaries: a Hangul code point split
// across writes, CRLF, LF and CR line endings, and events split and joined.
const REST: [&[u8]; 4] = [
    b"event: content_block_delta\r\ndata: {\"text\":\"\xed\x95",
    b"\x9c\xea\xb8\x80\"}\r\n\r",
    b"\nevent: ping\rdata: {}\r\rdata: tail\n",
    b"\nevent: message_stop\ndata: {}\n\n",
];

fn send_chunk(stream: &mut TcpStream, data: &[u8]) {
    write!(stream, "{:x}\r\n", data.len()).unwrap();
    stream.write_all(data).unwrap();
    stream.write_all(b"\r\n").unwrap();
    stream.flush().unwrap();
}

// Upstream sends the status and FIRST, then waits until the client has seen
// FIRST through Gateway. `rest` then finishes or abandons the response.
fn mock_upstream(
    rest: impl FnOnce(TcpStream) + Send + 'static,
) -> (
    SocketAddr,
    mpsc::Sender<()>,
    thread::JoinHandle<TcpListener>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (seen, wait) = mpsc::channel();
    let mock = thread::spawn(move || {
        let (mut stream, bytes) = receive_mock_request(&listener);
        assert!(bytes.ends_with(STREAM_BODY.as_bytes()));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        send_chunk(&mut stream, FIRST);
        wait.recv_timeout(Duration::from_secs(5))
            .expect("client never received the first event before upstream finished");
        rest(stream);
        listener
    });
    (address, seen, mock)
}

fn serve_once(upstream: SocketAddr) -> (SocketAddr, thread::JoinHandle<()>) {
    let local = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = local.local_addr().unwrap();
    let server = thread::spawn(move || {
        let provider =
            gateway::ModelProvider::new(&format!("http://{upstream}/v1/fixed"), UPSTREAM_TOKEN)
                .unwrap();
        let transport = gateway::Transport::new().unwrap();
        let (mut stream, _) = local.accept().unwrap();
        gateway::serve_connection(&mut stream, Some(CONFIGURED), &mut |authenticated| {
            provider
                .prepare(authenticated)?
                .send_once(|prepared| transport.exchange(prepared))
        });
    });
    (address, server)
}

// Returns the response head and the raw chunked body.
fn stream_through(address: SocketAddr, seen: mpsc::Sender<()>) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(request(&format!("X-Tessbit-Token: {CONFIGURED}\r\n"), STREAM_BODY).as_bytes())
        .unwrap();
    let mut bytes = Vec::new();
    let mut signalled = false;
    loop {
        let mut chunk = [0; 1024];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => panic!("relayed stream stalled: {error}"),
        }
        let Some(offset) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else {
            continue;
        };
        if !signalled && dechunk(&bytes[offset + 4..]).0.starts_with(FIRST) {
            signalled = true;
            seen.send(()).unwrap();
        }
    }
    let offset = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let head = String::from_utf8(bytes[..offset].to_vec()).unwrap();
    (head, bytes[offset..].to_vec())
}

#[test]
fn sse_events_reach_the_client_in_order_before_upstream_finishes() {
    let (upstream, seen, mock) = mock_upstream(|mut stream| {
        for part in REST {
            send_chunk(&mut stream, part);
            thread::sleep(Duration::from_millis(20));
        }
        stream.write_all(b"0\r\n\r\n").unwrap();
    });
    let (address, server) = serve_once(upstream);
    let (head, raw) = stream_through(address, seen);
    let (body, complete) = dechunk(&raw);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(complete);
    assert_eq!(body, [FIRST, &REST.concat()].concat());
    server.join().unwrap();
    assert_no_connection(&mock.join().unwrap());
}

#[test]
fn stream_failure_after_partial_relay_is_left_incomplete_and_not_retried() {
    let (upstream, seen, mock) = mock_upstream(|mut stream| {
        send_chunk(&mut stream, REST[0]);
        // Dropped without the terminating chunk: the upstream stream failed.
    });
    let (address, server) = serve_once(upstream);
    let (head, raw) = stream_through(address, seen);
    let (body, complete) = dechunk(&raw);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(!complete, "a failed stream must not look finished");
    // Even a client that accepts a close at a chunk boundary sees an error.
    assert!(raw.ends_with(gateway::INVALID_CHUNK));
    assert_eq!(body, [FIRST, REST[0]].concat());
    server.join().unwrap();
    assert_no_connection(&mock.join().unwrap());
}
