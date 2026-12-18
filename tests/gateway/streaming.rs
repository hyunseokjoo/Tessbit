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

type Outcomes = thread::JoinHandle<Vec<Option<gateway::Finished>>>;

// A fixed clock: every request starts at a multiple of 200 ms and ends 200 ms later.
fn ended(relay: gateway::Relay, status: Option<u16>) -> Option<gateway::Finished> {
    Some(gateway::Finished {
        relay,
        status,
        total: Duration::from_millis(200),
        first_text: None,
    })
}

// One Gateway serving `count` connections in turn, reporting how each ended.
fn serve(upstream: SocketAddr, count: usize) -> (SocketAddr, Outcomes) {
    let local = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = local.local_addr().unwrap();
    let server = thread::spawn(move || {
        let provider =
            gateway::ModelProvider::new(&format!("http://{upstream}/v1/fixed"), UPSTREAM_TOKEN)
                .unwrap();
        let transport = gateway::Transport::new().unwrap();
        let ticks = std::cell::Cell::new(0);
        let clock = || {
            ticks.set(ticks.get() + 1);
            Duration::from_millis(200 * ticks.get())
        };
        (0..count)
            .map(|_| {
                let (mut stream, _) = local.accept().unwrap();
                gateway::serve_connection(
                    &mut stream,
                    Some(CONFIGURED),
                    &clock,
                    &mut |authenticated| {
                        provider
                            .prepare(authenticated)?
                            .send_once(|prepared| transport.exchange(prepared))
                    },
                )
            })
            .collect()
    });
    (address, server)
}

fn open_stream(address: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(request(&format!("X-Tessbit-Token: {CONFIGURED}\r\n"), STREAM_BODY).as_bytes())
        .unwrap();
    stream
}

// Returns the response head and the raw chunked body.
fn stream_through(address: SocketAddr, seen: mpsc::Sender<()>) -> (String, Vec<u8>) {
    let mut stream = open_stream(address);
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
            // A mock that does not wait for this signal has dropped its receiver.
            let _ = seen.send(());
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
    let (address, server) = serve(upstream, 1);
    let (head, raw) = stream_through(address, seen);
    let (body, complete) = dechunk(&raw);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(complete);
    assert_eq!(body, [FIRST, &REST.concat()].concat());
    assert_eq!(
        server.join().unwrap(),
        [ended(gateway::Relay::Completed, Some(200))]
    );
    assert_no_connection(&mock.join().unwrap());
}

#[test]
fn stream_failure_after_partial_relay_is_left_incomplete_and_not_retried() {
    let (upstream, seen, mock) = mock_upstream(|mut stream| {
        send_chunk(&mut stream, REST[0]);
        // Dropped without the terminating chunk: the upstream stream failed.
    });
    let (address, server) = serve(upstream, 1);
    let (head, raw) = stream_through(address, seen);
    let (body, complete) = dechunk(&raw);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(!complete, "a failed stream must not look finished");
    // Even a client that accepts a close at a chunk boundary sees an error.
    assert!(raw.ends_with(gateway::INVALID_CHUNK));
    assert_eq!(body, [FIRST, REST[0]].concat());
    assert_eq!(
        server.join().unwrap(),
        [ended(gateway::Relay::UpstreamFailed, Some(200))]
    );
    assert_no_connection(&mock.join().unwrap());
}

#[test]
fn client_disconnect_closes_the_upstream_stream_once_and_the_next_request_completes() {
    let (upstream, seen, mock) = mock_upstream(|mut stream| {
        // Keep streaming pings until Gateway closes this upstream connection.
        let deadline = Instant::now() + Duration::from_secs(5);
        while stream.write_all(b"5\r\nping\n\r\n").is_ok() {
            assert!(
                Instant::now() < deadline,
                "upstream stream was never cancelled"
            );
            thread::sleep(Duration::from_millis(20));
        }
    });
    let (address, server) = serve(upstream, 2);
    let mut client = open_stream(address);
    let mut bytes = Vec::new();
    while !bytes.windows(FIRST.len()).any(|part| part == FIRST) {
        let mut chunk = [0; 1024];
        let n = client.read(&mut chunk).unwrap();
        assert_ne!(n, 0, "stream ended before the first event");
        bytes.extend_from_slice(&chunk[..n]);
    }
    seen.send(()).unwrap();
    drop(client);
    // The mock returns only after its upstream writes fail, then serves the
    // next request normally. Exactly one upstream request per client request.
    let listener = mock.join().unwrap();
    let mock = thread::spawn(move || {
        let (mut stream, _) = receive_mock_request(&listener);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        send_chunk(&mut stream, FIRST);
        stream.write_all(b"0\r\n\r\n").unwrap();
        listener
    });
    let (seen, _) = mpsc::channel();
    let (body, complete) = dechunk(&stream_through(address, seen).1);
    assert!(complete);
    assert_eq!(body, FIRST);
    assert_eq!(
        server.join().unwrap(),
        [
            ended(gateway::Relay::ClientGone, Some(200)),
            ended(gateway::Relay::Completed, Some(200))
        ]
    );
    assert_no_connection(&mock.join().unwrap());
}

#[test]
fn each_outcome_is_recorded_once_and_a_repeated_end_event_adds_nothing() {
    let project = Project::new();
    project.ok(&["init"], b"");
    let workspace = tessbit::Workspace::new(&project.0, &project.0).unwrap();
    let cases = [
        ("a", gateway::Relay::Completed, Some(200)),
        ("b", gateway::Relay::UpstreamFailed, None),
        ("c", gateway::Relay::ClientGone, Some(200)),
    ];
    for (id, relay, status) in cases {
        let mut finished = ended(relay, status).unwrap();
        finished.first_text = (id == "a").then_some(Duration::from_millis(80));
        assert!(gateway::record(&workspace, id, finished).unwrap());
    }
    let repeated = ended(gateway::Relay::ClientGone, Some(500)).unwrap();
    assert!(!gateway::record(&workspace, "a", repeated).unwrap());
    let rows = super::forwarding::gateway_rows(&project.0.join(".tessbit/tessbit.db"));
    assert_eq!(
        rows,
        [
            ("a".into(), "completed".into(), Some(200), 200, Some(80)),
            ("b".into(), "upstream_failed".into(), None, 200, None),
            ("c".into(), "client_gone".into(), Some(200), 200, None),
        ]
    );
}

// Each upstream read moves a shared virtual clock to that chunk's arrival time.
struct Timed(
    std::collections::VecDeque<(u64, &'static [u8])>,
    std::rc::Rc<std::cell::Cell<u64>>,
);

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let Some((at, bytes)) = self.0.pop_front() else {
            return Ok(0);
        };
        self.1.set(at);
        buffer[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

fn first_text_of(chunks: &[(u64, &'static [u8])]) -> (Vec<u8>, Option<gateway::Finished>) {
    let local = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = open_stream(local.local_addr().unwrap());
    let (mut stream, _) = local.accept().unwrap();
    let now = std::rc::Rc::new(std::cell::Cell::new(0));
    let body = Timed(chunks.iter().copied().collect(), now.clone());
    let mut body = Some(body);
    let finished = gateway::serve_connection(
        &mut stream,
        Some(CONFIGURED),
        &|| Duration::from_millis(now.get()),
        &mut |_| {
            Ok(gateway::ProviderResponse {
                status: 200,
                body: Box::new(body.take().unwrap()),
            })
        },
    );
    drop(stream);
    let mut bytes = Vec::new();
    client.read_to_end(&mut bytes).unwrap();
    let offset = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (relayed, complete) = dechunk(&bytes[offset..]);
    assert!(complete);
    (relayed, finished)
}

#[test]
fn first_text_time_skips_metadata_and_empty_deltas_and_leaves_bytes_unchanged() {
    let chunks: [(u64, &[u8]); 5] = [
        (10, b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{}}\n\nevent: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"\"}\n\n"),
        // Hangul split inside a code point; the event completes at 80 ms.
        (60, b"event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"\xed\x95"),
        (80, b"\x9c\xea\xb8\x80\"}\r\n\r"),
        (150, b"\nevent: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"!\"}\n\n"),
        (200, b"event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n"),
    ];
    let (relayed, finished) = first_text_of(&chunks);
    assert_eq!(relayed, chunks.map(|(_, bytes)| bytes).concat());
    assert_eq!(
        finished,
        Some(gateway::Finished {
            relay: gateway::Relay::Completed,
            status: Some(200),
            total: Duration::from_millis(200),
            first_text: Some(Duration::from_millis(80)),
        })
    );
    // Without output text the request is unmeasured, not zero.
    let (_, finished) = first_text_of(&[chunks[0], chunks[4]]);
    assert_eq!(finished.unwrap().first_text, None);
}
