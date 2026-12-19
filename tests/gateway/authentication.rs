use super::*;

#[test]
fn mock_server_only_dispatches_authenticated_requests_without_local_header() {
    let cases = [
        ("".to_string(), UNAUTHORIZED),
        (format!("X-Tessbit-Token: {INPUT_TOKEN}\r\n"), UNAUTHORIZED),
        ("X-Tessbit-Token:\r\n".into(), UNAUTHORIZED),
        (
            format!("X-Tessbit-Token: {CONFIGURED}\r\nx-tessbit-token: {CONFIGURED}\r\n"),
            UNAUTHORIZED,
        ),
        (
            format!("X-Tessbit-Token: {INPUT_TOKEN}\r\nX-Tessbit-Token: {CONFIGURED}\r\n"),
            UNAUTHORIZED,
        ),
        (
            format!("X-Tessbit-Token: {CONFIGURED}\r\nX-Tessbit-Token: {INPUT_TOKEN}\r\n"),
            UNAUTHORIZED,
        ),
        (
            format!("X-Tessbit-Token: {CONFIGURED},{INPUT_TOKEN}\r\n"),
            UNAUTHORIZED,
        ),
        (
            format!("X-Tessbit-Token: {CONFIGURED} {INPUT_TOKEN}\r\n"),
            UNAUTHORIZED,
        ),
        (format!("X-Tessbit-Token : {CONFIGURED}\r\n"), BAD_REQUEST),
        (format!(" X-Tessbit-Token: {CONFIGURED}\r\n"), BAD_REQUEST),
        (
            format!("X-Tessbit-Token: {CONFIGURED}\r\n folded\r\n"),
            BAD_REQUEST,
        ),
        (
            format!("X-Tessbit-Token: {CONFIGURED}\r\nContent-Length: 0\r\n"),
            BAD_REQUEST,
        ),
        (
            format!("X-Tessbit-Token: {CONFIGURED}\r\nTransfer-Encoding: chunked\r\n"),
            BAD_REQUEST,
        ),
        (
            format!("X-Tessbit-Token: {CONFIGURED}\r\nHost: duplicate\r\n"),
            BAD_REQUEST,
        ),
        (format!("X-Tessbit-Token: {CONFIGURED}\r\n"), ACCEPTED),
        (
            format!("x-TeSsBiT-ToKeN:\t{CONFIGURED} \t\r\nX-Trace: synthetic-trace-TB60\r\n"),
            ACCEPTED,
        ),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let count = cases.len();
    let mock = thread::spawn(move || {
        let mut reached = Vec::new();
        for _ in 0..count {
            let (mut connection, _) = listener.accept().unwrap();
            serve_authenticated_connection(&mut connection, Some(CONFIGURED), &mut |request| {
                reached.push(request.to_vec());
            });
        }
        reached
    });
    for (headers, expected) in cases {
        let response = exchange(address, request(&headers, BODY).as_bytes());
        assert_eq!(response, expected, "headers: {headers}");
        for marker in [CONFIGURED, INPUT_TOKEN, BODY] {
            assert!(!response.contains(marker));
        }
    }
    let reached = mock.join().unwrap();
    assert_eq!(
        reached.len(),
        2,
        "only the two valid requests reach the handler"
    );
    for (index, bytes) in reached.into_iter().enumerate() {
        let forwarded = String::from_utf8(bytes).unwrap();
        let headers = if index == 0 {
            ""
        } else {
            "X-Trace: synthetic-trace-TB60\r\n"
        };
        assert_eq!(forwarded, request(headers, BODY));
        assert!(!forwarded.to_ascii_lowercase().contains("x-tessbit-token"));
        assert!(!forwarded.contains(CONFIGURED));
    }
}

#[test]
fn absent_empty_or_ambiguous_configuration_never_reaches_handler() {
    for configured in [
        None,
        Some(""),
        Some(" \t"),
        Some("a,b"),
        Some("a b"),
        Some("secret\n"),
        Some("비밀"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mock = thread::spawn(move || {
            let mut reached = 0;
            for _ in 0..3 {
                let (mut connection, _) = listener.accept().unwrap();
                serve_authenticated_connection(&mut connection, configured, &mut |_| reached += 1);
            }
            reached
        });
        for headers in [
            "".to_string(),
            "X-Tessbit-Token:\r\n".into(),
            format!("X-Tessbit-Token: {CONFIGURED}\r\n"),
        ] {
            assert_eq!(
                exchange(address, request(&headers, BODY).as_bytes()),
                UNAUTHORIZED
            );
        }
        assert_eq!(mock.join().unwrap(), 0);
    }
}

#[test]
fn cli_authentication_keeps_responses_logs_and_existing_database_free_of_secrets() {
    let project = Project::new();
    project.ok(&["init"], b"");
    let database = project.0.join(".tessbit/tessbit.db");
    let before = fs::read(&database).unwrap();
    for configured in [None, Some(""), Some(CONFIGURED)] {
        let mut running = project.spawn_configured_command(
            &mut Command::new(env!("CARGO_BIN_EXE_tessbit")),
            &["gateway"],
            configured,
        );
        let address = running.address();
        for (headers, valid) in [
            ("".to_string(), false),
            (format!("X-Tessbit-Token: {INPUT_TOKEN}\r\n"), false),
            (format!("X-Tessbit-Token: {CONFIGURED}\r\n"), true),
            (
                format!("X-Tessbit-Token: {CONFIGURED}\r\nx-tessbit-token: {INPUT_TOKEN}\r\n"),
                false,
            ),
            (
                format!("X-Tessbit-Token: {CONFIGURED}, {INPUT_TOKEN}\r\n"),
                false,
            ),
        ] {
            let response = exchange(address, request(&headers, BODY).as_bytes());
            let valid = configured == Some(CONFIGURED) && valid;
            assert_eq!(response, if valid { BAD_GATEWAY } else { UNAUTHORIZED });
            for marker in [CONFIGURED, INPUT_TOKEN, BODY] {
                assert!(!response.contains(marker));
            }
        }
        running.stop();
        assert_eq!(
            running.output(),
            format!("Gateway listening on {address}\n")
        );
        assert_eq!(running.error(), "");
        assert_eq!(fs::read(&database).unwrap(), before);
    }
    // Scan every temporary artifact, including DB sidecars and CLI diagnostics.
    fn assert_clean(path: &std::path::Path) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                assert_clean(&path);
            } else {
                let bytes = fs::read(path).unwrap();
                for marker in [CONFIGURED, INPUT_TOKEN, BODY] {
                    assert!(
                        !bytes
                            .windows(marker.len())
                            .any(|window| window == marker.as_bytes())
                    );
                }
            }
        }
    }
    assert_clean(&project.0);
}

#[test]
fn malformed_or_incomplete_requests_never_reach_handler() {
    let cases = [
        "garbage\r\n\r\n".to_string(),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tessbit-Token: {CONFIGURED}\r\nBad: nul\0value\r\n\r\n"
        ),
        format!("GET / HTTP/1.1\r\nX-Tessbit-Token: {CONFIGURED}\r\n\r\n"),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tessbit-Token: {CONFIGURED}\r\nContent-Length: 1048577\r\n\r\n"
        ),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tessbit-Token: {CONFIGURED}\r\nContent-Length: +1\r\n\r\n"
        ),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tessbit-Token: {CONFIGURED}\r\nContent-Length: 999999999999999999999999999999999\r\n\r\n"
        ),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tessbit-Token: {CONFIGURED}\r\nContent-Length: 10\r\n\r\nshort"
        ),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tessbit-Token: {CONFIGURED}\r\nExtra: {}\r\n\r\n",
            "a".repeat(16 * 1024)
        ),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let count = cases.len();
    let mock = thread::spawn(move || {
        let mut reached = 0;
        for _ in 0..count {
            let (mut connection, _) = listener.accept().unwrap();
            serve_authenticated_connection(&mut connection, Some(CONFIGURED), &mut |_| {
                reached += 1
            });
        }
        reached
    });
    for request in cases {
        assert_eq!(exchange(address, request.as_bytes()), BAD_REQUEST);
    }
    assert_eq!(mock.join().unwrap(), 0);
}

#[test]
fn missing_authentication_is_rejected_before_waiting_for_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mock = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        serve_authenticated_connection(&mut connection, Some(CONFIGURED), &mut |_| {
            panic!("unauthenticated request reached handler")
        });
    });
    assert_eq!(
        exchange(
            address,
            b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\n"
        ),
        UNAUTHORIZED
    );
    mock.join().unwrap();
}
