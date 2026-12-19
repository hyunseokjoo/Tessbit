use super::*;

const MODEL_BODY: &str = r#"{ "model":"synthetic-model-TB27", "messages":[{"role":"user","content":"synthetic-private-body-TB27 한글"}], "stream":false }"#;
const REPLY: &[u8] = b"synthetic-private-reply-TB27\0\xff\r\n";

fn roundtrip(address: SocketAddr, request: &[u8]) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request).unwrap();
    let mut bytes = Vec::new();
    loop {
        let mut chunk = [0; 1024];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(error) => panic!("local response failed: {error}"),
        }
    }
    let offset = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let head = std::str::from_utf8(&bytes[..offset]).unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    if !head.contains("\r\nTransfer-Encoding: chunked\r\n") {
        return (status, bytes[offset..].to_vec());
    }
    let (body, complete) = dechunk(&bytes[offset..]);
    assert!(complete, "relayed response is missing its final chunk");
    (status, body)
}

// Decode the gateway's chunked framing. Returns the bytes decoded so far and
// whether the terminating chunk arrived; a partial trailing chunk or the
// failure marker ends decoding.
pub(super) fn dechunk(mut bytes: &[u8]) -> (Vec<u8>, bool) {
    let mut body = Vec::new();
    while let Some(end) = bytes.windows(2).position(|part| part == b"\r\n") {
        if bytes == gateway::INVALID_CHUNK {
            break;
        }
        let size = usize::from_str_radix(std::str::from_utf8(&bytes[..end]).unwrap(), 16).unwrap();
        let rest = &bytes[end + 2..];
        if rest.len() < size + 2 {
            break;
        }
        assert_eq!(&rest[size..size + 2], b"\r\n");
        if size == 0 {
            return (body, true);
        }
        body.extend_from_slice(&rest[..size]);
        bytes = &rest[size + 2..];
    }
    (body, false)
}

// request_id, outcome, status, total_ms, first_text_ms
type GatewayRow = (String, String, Option<i64>, i64, Option<i64>);

pub(super) fn gateway_rows(database: &std::path::Path) -> Vec<GatewayRow> {
    use sqlx_core::{connection::ConnectOptions, query_as::query_as};
    futures_executor::block_on(async {
        let mut conn = sqlx_sqlite::SqliteConnectOptions::new()
            .filename(database)
            .connect()
            .await
            .unwrap();
        query_as("SELECT request_id, outcome, status, total_ms, first_text_ms FROM gateway_request ORDER BY rowid")
            .fetch_all(&mut conn)
            .await
            .unwrap()
    })
}

fn read_body(response: gateway::ProviderResponse) -> (u16, Vec<u8>) {
    let mut body = Vec::new();
    let status = response.status;
    let mut reader = response.body;
    reader.read_to_end(&mut body).unwrap();
    (status, body)
}

fn valid_request(body: &str) -> String {
    request(&format!("X-Tessbit-Token: {CONFIGURED}\r\n"), body)
}

fn reply(stream: &mut TcpStream, status: u16, headers: &str, body: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
}

fn assert_pinned(bytes: &[u8], authority: SocketAddr, body: &str) {
    let offset = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let head = std::str::from_utf8(&bytes[..offset])
        .unwrap()
        .to_ascii_lowercase();
    assert!(head.starts_with("post /v1/fixed http/1.1\r\n"));
    assert!(head.contains(&format!("host: {authority}\r\n")));
    assert!(head.contains(&format!(
        "authorization: bearer {}\r\n",
        UPSTREAM_TOKEN.to_ascii_lowercase()
    )));
    assert_eq!(&bytes[offset..], body.as_bytes());
    for marker in [
        CONFIGURED,
        INPUT_TOKEN,
        INJECTED_TOKEN,
        "x-tessbit-token",
        "proxy-authorization",
        "x-api-key",
        "x-provider-url",
        "forwarded:",
    ] {
        assert!(
            !head.contains(&marker.to_ascii_lowercase()),
            "leaked request header"
        );
    }
}

fn assert_clean(root: &std::path::Path) {
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_clean(&path);
        } else {
            let bytes = fs::read(path).unwrap();
            for secret in [
                CONFIGURED.as_bytes(),
                INPUT_TOKEN.as_bytes(),
                UPSTREAM_TOKEN.as_bytes(),
                INJECTED_TOKEN.as_bytes(),
                MODEL_BODY.as_bytes(),
                REPLY,
                b"Authorization:",
                b"synthetic-private-body-TB27",
            ] {
                assert!(
                    !bytes.windows(secret.len()).any(|part| part == secret),
                    "secret in temporary artifact"
                );
            }
        }
    }
}

#[test]
fn rust_path_preserves_success_and_429_bytes_once_and_rejects_before_transport() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let selected_address = selected.local_addr().unwrap();
    let forbidden = TcpListener::bind("127.0.0.1:0").unwrap();
    let forbidden_address = forbidden.local_addr().unwrap();
    let mock = thread::spawn(move || {
        for status in [200, 429] {
            let (mut stream, bytes) = receive_mock_request(&selected);
            assert_pinned(&bytes, selected_address, MODEL_BODY);
            reply(&mut stream, status, "", REPLY);
        }
        selected
    });
    let body_cases = [
        r#"{"stream":true,"stream":true}"#,
        r#"{"stream":true,"stream":false}"#,
        r#"{"stream":false,"stream":false}"#,
        r#"{"stream":"false"}"#,
        r#"{"stream":null}"#,
        r#"{"stream":0}"#,
        "[]",
        "null",
        "invalid",
        "{}{}",
        r#"{"stream":false,"bad":}"#,
    ];
    let local = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = local.local_addr().unwrap();
    let count = 2 + body_cases.len() + 3;
    let server = thread::spawn(move || {
        let provider = gateway::ModelProvider::new(
            &format!("http://{selected_address}/v1/fixed"),
            UPSTREAM_TOKEN,
        )
        .unwrap();
        let transport = gateway::Transport::new().unwrap();
        (0..count)
            .map(|_| {
                let (mut stream, _) = local.accept().unwrap();
                gateway::serve_connection(
                    &mut stream,
                    Some(CONFIGURED),
                    &|| Duration::ZERO,
                    &mut |authenticated| {
                        provider
                            .prepare(authenticated)?
                            .send_once(|prepared| transport.exchange(prepared))
                    },
                )
            })
            .collect::<Vec<_>>()
    });
    let injected = request(&format!("X-Tessbit-Token: {CONFIGURED}\r\nAuthorization: Bearer {INJECTED_TOKEN}\r\nProxy-Authorization: {INJECTED_TOKEN}\r\nX-Api-Key: {INJECTED_TOKEN}\r\nX-Provider-Url: http://{forbidden_address}\r\nForwarded: host={forbidden_address}\r\n"), MODEL_BODY)
        .replace("POST /local", &format!("PUT //{forbidden_address}/evil"));
    for status in [200, 429] {
        assert_eq!(
            roundtrip(address, injected.as_bytes()),
            (status, REPLY.to_vec())
        );
    }
    for body in body_cases {
        assert_eq!(roundtrip(address, valid_request(body).as_bytes()).0, 400);
    }
    for headers in [
        String::new(),
        format!("X-Tessbit-Token: {INPUT_TOKEN}\r\n"),
        format!("X-Tessbit-Token: {CONFIGURED}\r\nx-tessbit-token: {CONFIGURED}\r\n"),
    ] {
        assert_eq!(
            roundtrip(address, request(&headers, MODEL_BODY).as_bytes()).0,
            401
        );
    }
    // Only the two requests that reached the provider have an outcome.
    let outcomes = server.join().unwrap();
    assert_eq!(
        outcomes[..2],
        [200, 429].map(|status| Some(gateway::Finished {
            relay: gateway::Relay::Completed,
            status: Some(status),
            total: Duration::ZERO,
            first_text: None,
        }))
    );
    assert!(outcomes[2..].iter().all(Option::is_none));
    assert_no_connection(&mock.join().unwrap());
    assert_no_connection(&forbidden);
}

#[test]
fn cli_relays_once_ignores_environment_proxies_and_keeps_logs_and_database_clean() {
    let project = Project::new();
    project.ok(&["init"], b"");
    let database = project.0.join(".tessbit/tessbit.db");
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let selected_address = selected.local_addr().unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{selected_address}/v1/fixed");
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let mock = thread::spawn(move || {
        for status in [200, 429] {
            let (mut stream, bytes) = receive_mock_request(&selected);
            assert_pinned(&bytes, selected_address, MODEL_BODY);
            reply(&mut stream, status, "", REPLY);
        }
        selected
    });
    let mut running = project.spawn_environment_command(
        &mut Command::new(env!("CARGO_BIN_EXE_tessbit")),
        &["gateway"],
        Some(CONFIGURED),
        &[
            ("TESSBIT_PROVIDER_ENDPOINT", endpoint.as_ref()),
            ("TESSBIT_PROVIDER_TOKEN", UPSTREAM_TOKEN.as_ref()),
            ("HTTP_PROXY", proxy_url.as_ref()),
            ("HTTPS_PROXY", proxy_url.as_ref()),
            ("ALL_PROXY", proxy_url.as_ref()),
            ("http_proxy", proxy_url.as_ref()),
            ("https_proxy", proxy_url.as_ref()),
            ("all_proxy", proxy_url.as_ref()),
            ("NO_PROXY", "".as_ref()),
            ("no_proxy", "".as_ref()),
        ],
    );
    let address = running.address();
    for status in [200, 429] {
        assert_eq!(
            roundtrip(address, valid_request(MODEL_BODY).as_bytes()),
            (status, REPLY.to_vec())
        );
    }
    for body in [
        r#"{"stream":"true"}"#,
        r#"{"stream":true,"stream":false}"#,
        "invalid",
    ] {
        assert_eq!(roundtrip(address, valid_request(body).as_bytes()).0, 400);
    }
    for headers in [String::new(), format!("X-Tessbit-Token: {INPUT_TOKEN}\r\n")] {
        assert_eq!(
            roundtrip(address, request(&headers, MODEL_BODY).as_bytes()).0,
            401
        );
    }
    running.stop();
    assert_eq!(running.error(), "");
    assert_eq!(
        running.output(),
        format!("Gateway listening on {address}\n")
    );
    assert_no_connection(&mock.join().unwrap());
    assert_no_connection(&proxy);
    // One record per provider request, none for rejected ones. assert_clean
    // below proves no request body or credential reached the database.
    let rows = gateway_rows(&database);
    assert_eq!(
        rows.iter()
            .map(|(_, outcome, status, _, _)| (outcome.as_str(), *status))
            .collect::<Vec<_>>(),
        [("completed", Some(200)), ("completed", Some(429))]
    );
    assert_ne!(rows[0].0, rows[1].0);
    assert_clean(&project.0);
}

#[test]
fn real_transport_refuses_redirects_and_never_retries_failures() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let selected_address = selected.local_addr().unwrap();
    let forbidden = TcpListener::bind("127.0.0.1:0").unwrap();
    let location = format!("http://{}/redirected", forbidden.local_addr().unwrap());
    let statuses = [
        300, 301, 302, 303, 304, 305, 307, 308, 399, 408, 421, 429, 500, 502, 503, 504,
    ];
    let mock = thread::spawn(move || {
        for status in statuses {
            let (mut stream, _) = receive_mock_request(&selected);
            reply(
                &mut stream,
                status,
                &format!("Location: {location}\r\nRetry-After: 0\r\n"),
                REPLY,
            );
        }
        // An accepted request with no response must also never be retried.
        let (stream, _) = receive_mock_request(&selected);
        drop(stream);
        selected
    });
    let provider = gateway::ModelProvider::new(
        &format!("http://{selected_address}/v1/fixed"),
        UPSTREAM_TOKEN,
    )
    .unwrap();
    let transport = gateway::Transport::new().unwrap();
    for status in statuses {
        let result = provider
            .prepare(valid_request(MODEL_BODY).as_bytes())
            .unwrap()
            .send_once(|prepared| transport.exchange(prepared));
        if (300..400).contains(&status) {
            assert_eq!(result.err(), Some(gateway::ProviderError::Redirect));
        } else {
            assert_eq!(read_body(result.unwrap()), (status, REPLY.to_vec()));
        }
    }
    assert_eq!(
        provider
            .prepare(valid_request(MODEL_BODY).as_bytes())
            .unwrap()
            .send_once(|prepared| transport.exchange(prepared))
            .err(),
        Some(gateway::ProviderError::Transport)
    );
    assert_no_connection(&mock.join().unwrap());
    assert_no_connection(&forbidden);
}

#[test]
fn real_transport_keeps_chunked_and_encoded_response_entity_bytes() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = selected.local_addr().unwrap();
    // A gzip entity, deliberately sent without JSON or UTF-8 interpretation.
    let gzip = b"\x1f\x8b\x08\x00synthetic-compressed-TB27\xff";
    let mock = thread::spawn(move || {
        let (mut stream, _) = receive_mock_request(&selected);
        write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Encoding: gzip\r\n\r\n{:x}\r\n", gzip.len()).unwrap();
        stream.write_all(gzip).unwrap();
        stream.write_all(b"\r\n0\r\n\r\n").unwrap();
        selected
    });
    let provider =
        gateway::ModelProvider::new(&format!("http://{address}/v1/fixed"), UPSTREAM_TOKEN).unwrap();
    let transport = gateway::Transport::new().unwrap();
    let response = provider
        .prepare(valid_request(MODEL_BODY).as_bytes())
        .unwrap()
        .send_once(|prepared| transport.exchange(prepared))
        .unwrap();
    assert_eq!(read_body(response), (200, gzip.to_vec()));
    assert_no_connection(&mock.join().unwrap());
}

#[test]
fn transport_never_normalizes_the_configured_path_into_a_different_target() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = selected.local_addr().unwrap();
    let transport = gateway::Transport::new().unwrap();
    for path in ["/v1/../other", "/./fixed", "/%2e/fixed", "/v1/%2E%2e/other"] {
        let provider =
            gateway::ModelProvider::new(&format!("http://{address}{path}"), UPSTREAM_TOKEN)
                .unwrap();
        let result = provider
            .prepare(valid_request(MODEL_BODY).as_bytes())
            .unwrap()
            .send_once(|prepared| transport.exchange(prepared));
        assert_eq!(result.err(), Some(gateway::ProviderError::Transport));
        assert_no_connection(&selected);
    }
}

#[test]
fn record_failure_changes_neither_the_response_nor_the_listener() {
    use sqlx_core::{connection::ConnectOptions, raw_sql::raw_sql};
    #[derive(Clone, Copy)]
    enum Failure {
        Garbage,
        DroppedTable,
        Locked,
    }
    for failure in [Failure::Garbage, Failure::DroppedTable, Failure::Locked] {
        let project = Project::new();
        project.ok(&["init"], b"");
        let database = project.0.join(".tessbit/tessbit.db");
        // Held until the end of this case: another process's exclusive lock.
        let mut holder = None;
        let connect = || {
            futures_executor::block_on(
                sqlx_sqlite::SqliteConnectOptions::new()
                    .filename(&database)
                    .connect(),
            )
            .unwrap()
        };
        match failure {
            Failure::Garbage => fs::write(&database, [b'x'; 4096].as_slice()).unwrap(),
            Failure::DroppedTable => {
                futures_executor::block_on(
                    raw_sql("DROP TABLE gateway_request").execute(&mut connect()),
                )
                .unwrap();
            }
            Failure::Locked => {
                let mut conn = connect();
                futures_executor::block_on(raw_sql("BEGIN EXCLUSIVE").execute(&mut conn)).unwrap();
                holder = Some(conn);
            }
        }
        let selected = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/v1/fixed", selected.local_addr().unwrap());
        let mock = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = receive_mock_request(&selected);
                reply(&mut stream, 200, "", REPLY);
            }
            selected
        });
        let mut running = project.spawn_environment_command(
            &mut Command::new(env!("CARGO_BIN_EXE_tessbit")),
            &["gateway"],
            Some(CONFIGURED),
            &[
                ("TESSBIT_PROVIDER_ENDPOINT", endpoint.as_ref()),
                ("TESSBIT_PROVIDER_TOKEN", UPSTREAM_TOKEN.as_ref()),
            ],
        );
        let address = running.address();
        let started = Instant::now();
        for _ in 0..2 {
            assert_eq!(
                roundtrip(address, valid_request(MODEL_BODY).as_bytes()),
                (200, REPLY.to_vec())
            );
        }
        // Requests are served in turn, so this one waits for the second record.
        assert_eq!(
            roundtrip(address, request("", MODEL_BODY).as_bytes()).0,
            401
        );
        // A locked database is given up on well before the 5 s busy timeout
        // that other commands use, so it never stalls the next request long.
        assert!(started.elapsed() < Duration::from_secs(4));
        running.stop();
        drop(holder);
        let error = running.error();
        assert_eq!(
            error.matches("tessbit: statistics unavailable: ").count(),
            2,
            "{error}"
        );
        assert_no_connection(&mock.join().unwrap());
        assert_clean(&project.0);
    }
}
