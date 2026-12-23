use super::*;

#[test]
fn provider_destination_and_authentication_ignore_local_headers_paths_and_body_fields() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let selected_address = selected.local_addr().unwrap();
    let unselected = TcpListener::bind("127.0.0.1:0").unwrap();
    let unselected_address = unselected.local_addr().unwrap();
    let endpoint = format!("http://{selected_address}/v1/configured");
    let provider = gateway::ModelProvider::new(&endpoint, UPSTREAM_TOKEN).unwrap();
    let body = format!(
        r#"{{"base_url":"http://{unselected_address}/evil","endpoint":"http://{unselected_address}","provider":"other","authorization":"synthetic-body-auth-TB61"}}"#
    );
    let headers = format!(
        "X-Tessbit-Token: {CONFIGURED}\r\nAuthorization: Bearer {INJECTED_TOKEN}\r\nProxy-Authorization: {INJECTED_TOKEN}\r\nX-Api-Key: {INJECTED_TOKEN}\r\nX-Provider-Url: http://{unselected_address}/evil\r\nForwarded: host={unselected_address}\r\nConnection: Authorization\r\n"
    );
    let valid = request(&headers, &body)
        .replace("Host: localhost", &format!("Host: {unselected_address}"))
        .replace("POST /local", &format!("PUT //{unselected_address}/evil"));
    let cases = [
        (request("", &body), UNAUTHORIZED),
        (
            request(&format!("X-Tessbit-Token: {INPUT_TOKEN}\r\n"), &body),
            UNAUTHORIZED,
        ),
        (valid.clone(), ACCEPTED),
        (
            valid.replace("Authorization: Bearer", "aUtHoRiZaTiOn: Bearer"),
            ACCEPTED,
        ),
        (
            request(&format!("X-Tessbit-Token: {CONFIGURED}\r\n"), &body),
            ACCEPTED,
        ),
    ];
    let upstream = thread::spawn(move || {
        let mut received = Vec::new();
        for _ in 0..3 {
            let (mut stream, bytes) = receive_mock_request(&selected);
            received.push(bytes);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        }
        assert_no_connection(&selected);
        received
    });
    let local = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = local.local_addr().unwrap();
    let count = cases.len();
    let gateway = thread::spawn(move || {
        let mut results = Vec::new();
        for _ in 0..count {
            let (mut stream, _) = local.accept().unwrap();
            serve_authenticated_connection(&mut stream, Some(CONFIGURED), &mut |request| {
                results.push(
                    provider
                        .prepare(request)
                        .and_then(|request| request.send_once(loopback_exchange))
                        .map(|response| response.status),
                );
            });
        }
        results
    });
    for (input, expected) in cases {
        assert_eq!(exchange(address, input.as_bytes()), expected);
    }
    assert_eq!(gateway.join().unwrap(), vec![Ok(200); 3]);
    for received in upstream.join().unwrap() {
        let expected = format!(
            "POST /v1/configured HTTP/1.1\r\nHost: {selected_address}\r\nAuthorization: Bearer {UPSTREAM_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(received, expected.as_bytes());
        for secret in [CONFIGURED, INPUT_TOKEN, INJECTED_TOKEN] {
            assert!(
                !received
                    .windows(secret.len())
                    .any(|bytes| bytes == secret.as_bytes())
            );
        }
    }
    assert_no_connection(&unselected);
}

#[test]
fn gateway_rejects_actual_redirect_statuses_without_contacting_location() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = selected.local_addr().unwrap();
    let unselected = TcpListener::bind("127.0.0.1:0").unwrap();
    let location = format!(
        "http://{}/synthetic-location-secret-TB61",
        unselected.local_addr().unwrap()
    );
    let provider =
        gateway::ModelProvider::new(&format!("http://{address}/fixed"), UPSTREAM_TOKEN).unwrap();
    let statuses = [300, 301, 302, 303, 304, 305, 307, 308, 399, 200, 429];
    let mock = thread::spawn(move || {
        for status in statuses {
            let (mut stream, _) = receive_mock_request(&selected);
            write!(
                stream,
                "HTTP/1.1 {status} Mock\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
        }
        assert_no_connection(&selected);
    });
    let local_request = request("", "{}");
    for status in statuses {
        let result = provider
            .prepare(local_request.as_bytes())
            .unwrap()
            .send_once(loopback_exchange)
            .map(|response| response.status);
        if (300..400).contains(&status) {
            assert_eq!(result.err(), Some(gateway::ProviderError::Redirect));
        } else {
            assert_eq!(result, Ok(status));
        }
    }
    mock.join().unwrap();
    assert_no_connection(&unselected);
}

#[test]
fn invalid_provider_settings_stop_before_transport_and_errors_are_redacted() {
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/fixed", selected.local_addr().unwrap());
    let mut cases = vec![
        (String::new(), UPSTREAM_TOKEN.to_string()),
        (endpoint.clone(), String::new()),
        (
            endpoint.clone(),
            format!("{UPSTREAM_TOKEN}\r\nAuthorization: injected"),
        ),
        (endpoint.clone(), format!("{UPSTREAM_TOKEN},other")),
        (endpoint.clone(), format!("{UPSTREAM_TOKEN} value")),
        (endpoint.clone(), "=padding".into()),
        (endpoint.clone(), "비밀".into()),
    ];
    for invalid in [
        "ftp://example.com/fixed",
        "https://",
        "https://user:synthetic-url-secret-TB61@example.com/fixed",
        "https://example.com/fixed?token=synthetic-query-secret-TB61",
        "https://example.com/fixed#fragment",
        "https://example.com\\evil/fixed",
        "https://example.com/with space",
        "https://example.com/with\r\nheader",
        "https://example.com:",
        "https://example.com:0/fixed",
        "https://example.com:65536/fixed",
        "https://example.com:+443/fixed",
        "https://example.com:443:80/fixed",
        "https://example.com%2Fevil/fixed",
        "https://-invalid.example/fixed",
        "https://invalid..example/fixed",
        "https://127.1/fixed",
        "https://[::1/fixed",
        "https://[::1]suffix/fixed",
        "https://[not-ipv6]/fixed",
        "https://example.com/invalid%2",
        "https://example.com/invalid%GG",
        "https://example.com/<invalid>",
        "http://example.com/fixed",
        "http://192.0.2.1/fixed",
        "http://[::ffff:127.0.0.1]/fixed",
    ] {
        cases.push((invalid.to_string(), UPSTREAM_TOKEN.to_string()));
    }
    let mut exchanges = 0;
    for (endpoint, credential) in cases {
        let result = gateway::ModelProvider::new(&endpoint, &credential).and_then(|provider| {
            provider
                .prepare(request("", "{}").as_bytes())?
                .send_once(|prepared| {
                    exchanges += 1;
                    loopback_exchange(prepared)
                })
                .map(|response| response.status)
        });
        assert_eq!(result.err(), Some(gateway::ProviderError::Configuration));
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "Invalid Gateway provider configuration");
        for marker in [
            UPSTREAM_TOKEN,
            "synthetic-url-secret",
            "synthetic-query-secret",
        ] {
            assert!(!format!("{error:?}: {error}").contains(marker));
        }
    }
    assert_eq!(exchanges, 0);
    assert_no_connection(&selected);
    assert_no_connection(&other);
}

#[test]
fn provider_preserves_configured_https_and_ipv6_authorities_and_redacts_exchange_failures() {
    for (endpoint, expected_authority, expected_tls, target) in [
        (
            "https://models.example/v1/messages",
            "models.example:443",
            true,
            "/v1/messages",
        ),
        (
            "https://models.example:8443",
            "models.example:8443",
            true,
            "/",
        ),
        (
            "https://[::1]/v1/%6dessages",
            "[::1]:443",
            true,
            "/v1/%6dessages",
        ),
        ("http://[::1]:12345/fixed", "[::1]:12345", false, "/fixed"),
        ("http://127.0.0.1/fixed", "127.0.0.1:80", false, "/fixed"),
    ] {
        let provider = gateway::ModelProvider::new(endpoint, "synthetic-token+/==").unwrap();
        let local = request("", "{}");
        let prepared = provider.prepare(local.as_bytes()).unwrap();
        assert_eq!(
            prepared
                .send_once(|prepared| {
                    let (authority, tls, bytes) = prepared.wire_parts();
                    assert_eq!(authority, expected_authority);
                    assert_eq!(tls, expected_tls);
                    assert!(bytes.starts_with(format!("POST {target} HTTP/1.1\r\n").as_bytes()));
                    Ok(gateway::ProviderResponse {
                        status: 204,
                        body: Box::new(std::io::empty()),
                    })
                })
                .map(|response| response.status),
            Ok(204)
        );
        let error = provider
            .prepare(local.as_bytes())
            .unwrap()
            .send_once(|_| Err(()))
            .unwrap_err();
        assert_eq!(error.to_string(), "Gateway provider exchange failed");
        assert!(!format!("{error:?}: {error}").contains("synthetic-token"));
    }
}

#[test]
fn cli_provider_configuration_is_validated_before_listening_without_secret_output() {
    let project = Project::new();
    project.ok(&["init"], b"");
    let database = project.0.join(".tessbit/tessbit.db");
    let before = fs::read(&database).unwrap();
    let selected = TcpListener::bind("127.0.0.1:0").unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/fixed", selected.local_addr().unwrap());
    let invalid_url = "https://synthetic-url-secret-TB61@example.com/fixed";
    let invalid_token = format!("{UPSTREAM_TOKEN}\nsynthetic-injected-secret-TB61");
    for environment in [
        vec![("TESSBIT_PROVIDER_ENDPOINT", endpoint.as_str())],
        vec![("TESSBIT_PROVIDER_TOKEN", UPSTREAM_TOKEN)],
        vec![
            ("TESSBIT_PROVIDER_ENDPOINT", invalid_url),
            ("TESSBIT_PROVIDER_TOKEN", UPSTREAM_TOKEN),
        ],
        vec![
            ("TESSBIT_PROVIDER_ENDPOINT", endpoint.as_str()),
            ("TESSBIT_PROVIDER_TOKEN", invalid_token.as_str()),
        ],
        vec![
            ("TESSBIT_PROVIDER_ENDPOINT", ""),
            ("TESSBIT_PROVIDER_TOKEN", UPSTREAM_TOKEN),
        ],
    ] {
        let environment: Vec<_> = environment
            .into_iter()
            .map(|(key, value)| (key, value.as_ref()))
            .collect();
        let mut running = project.spawn_environment_command(
            &mut Command::new(env!("CARGO_BIN_EXE_tessbit")),
            &["gateway"],
            Some(CONFIGURED),
            &environment,
        );
        assert_eq!(running.wait().code(), Some(1));
        assert_eq!(running.output(), "");
        assert_eq!(
            running.error(),
            "tessbit: Invalid Gateway provider configuration\n"
        );
    }
    #[cfg(unix)]
    {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let non_unicode = OsString::from_vec(b"synthetic-nonunicode-secret-TB61\xff".to_vec());
        for environment in [
            vec![
                ("TESSBIT_PROVIDER_ENDPOINT", non_unicode.as_os_str()),
                ("TESSBIT_PROVIDER_TOKEN", UPSTREAM_TOKEN.as_ref()),
            ],
            vec![
                ("TESSBIT_PROVIDER_ENDPOINT", endpoint.as_ref()),
                ("TESSBIT_PROVIDER_TOKEN", non_unicode.as_os_str()),
            ],
        ] {
            let mut running = project.spawn_environment_command(
                &mut Command::new(env!("CARGO_BIN_EXE_tessbit")),
                &["gateway"],
                Some(CONFIGURED),
                &environment,
            );
            assert_eq!(running.wait().code(), Some(1));
            assert_eq!(running.output(), "");
            assert_eq!(
                running.error(),
                "tessbit: Invalid Gateway provider configuration\n"
            );
        }
    }
    let mock = thread::spawn(move || {
        let (mut stream, _) = receive_mock_request(&selected);
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .unwrap();
        assert_no_connection(&selected);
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
    assert_eq!(
        exchange(
            address,
            request(&format!("X-Tessbit-Token: {INPUT_TOKEN}\r\n"), "{}").as_bytes()
        ),
        UNAUTHORIZED
    );
    assert_eq!(fs::read(&database).unwrap(), before);
    let response = exchange(
        address,
        request(&format!("X-Tessbit-Token: {CONFIGURED}\r\n"), "{}").as_bytes(),
    );
    assert!(response.starts_with("HTTP/1.1 204 "));
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        !head.to_ascii_lowercase().contains("content-length:"),
        "RFC 9110 section 8.6 forbids Content-Length on 204"
    );
    assert_eq!(body, "");
    assert_eq!(
        exchange(address, request("", "{}").as_bytes()),
        UNAUTHORIZED,
        "requests are served in turn, so this reply follows the record of the 204"
    );
    running.stop();
    assert_eq!(running.error(), "");
    mock.join().unwrap();
    assert_no_connection(&other);
    let rows = forwarding::gateway_rows(&database);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].1.as_str(), rows[0].2), ("completed", Some(204)));
    fn assert_clean(root: &std::path::Path) {
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                assert_clean(&path);
            } else {
                let output = fs::read(path).unwrap();
                for marker in [
                    CONFIGURED,
                    UPSTREAM_TOKEN,
                    INJECTED_TOKEN,
                    "synthetic-url-secret-TB61",
                    "synthetic-nonunicode-secret-TB61",
                ] {
                    assert!(
                        !output
                            .windows(marker.len())
                            .any(|bytes| bytes == marker.as_bytes())
                    );
                }
            }
        }
    }
    assert_clean(&project.0);
}
