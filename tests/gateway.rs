use std::{
    fs::{self, File},
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

#[allow(dead_code)]
#[path = "../src/gateway.rs"]
mod gateway;

const CONFIGURED: &str = "synthetic-configured-secret-TB60";
const INPUT_TOKEN: &str = "synthetic-input-secret-TB60";
const BODY: &str = "synthetic-private-body-TB60";

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-gateway-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn spawn(&self, args: &[&str]) -> Running {
        self.spawn_command(Command::new(env!("CARGO_BIN_EXE_tessbit")), args)
    }

    #[cfg(unix)]
    fn spawn_with_sigint(&self, args: &[&str], disposition: usize) -> Running {
        use std::os::unix::process::CommandExt;

        unsafe extern "C" {
            fn signal(number: i32, handler: usize) -> usize;
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessbit"));
        // SAFETY: signal is async-signal-safe; this changes only the forked child's
        // SIGINT disposition before exec (0 = SIG_DFL, 1 = SIG_IGN on Unix).
        unsafe {
            command.pre_exec(move || {
                if signal(2, disposition) == usize::MAX {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self.spawn_command(command, args)
    }

    fn spawn_command(&self, mut command: Command, args: &[&str]) -> Running {
        self.spawn_configured_command(&mut command, args, None)
    }

    fn spawn_configured_command(
        &self,
        command: &mut Command,
        args: &[&str],
        token: Option<&str>,
    ) -> Running {
        self.spawn_environment_command(command, args, token, &[])
    }

    fn spawn_environment_command(
        &self,
        command: &mut Command,
        args: &[&str],
        token: Option<&str>,
        environment: &[(&str, &std::ffi::OsStr)],
    ) -> Running {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stdout = self.0.join(format!("{id}.out"));
        let stderr = self.0.join(format!("{id}.err"));
        command.env_clear();
        command.envs(environment.iter().copied());
        if let Some(token) = token {
            command.env("TESSBIT_GATEWAY_TOKEN", token);
        }
        let child = command
            .args(args)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_CONFIG_HOME", &self.0)
            .env("XDG_DATA_HOME", &self.0)
            .env("XDG_STATE_HOME", &self.0)
            .env("XDG_CACHE_HOME", &self.0)
            .env("APPDATA", &self.0)
            .env("LOCALAPPDATA", &self.0)
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(File::create(&stdout).unwrap())
            .stderr(File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        Running {
            child,
            stdout,
            stderr,
        }
    }

    fn ok(&self, args: &[&str], input: &[u8]) -> String {
        let mut running = self.spawn(args);
        running
            .child
            .stdin
            .take()
            .unwrap()
            .write_all(input)
            .unwrap();
        assert!(running.wait().success(), "{}", running.error());
        assert_eq!(running.error(), "");
        running.output()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Running {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Running {
    fn output(&self) -> String {
        fs::read_to_string(&self.stdout).unwrap()
    }

    fn error(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap()
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "child timed out: {}",
                self.error()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn address(&mut self) -> SocketAddr {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = self.output().strip_prefix("Gateway listening on ")
                && let Ok(address) = value.trim().parse()
            {
                return address;
            }
            assert!(self.child.try_wait().unwrap().is_none(), "{}", self.error());
            assert!(Instant::now() < deadline, "listener startup timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn explicit_foreground_listener_owns_and_releases_ephemeral_loopback_ports() {
    let project = Project::new();
    for args in [
        vec!["gateway"],
        vec!["gateway", "--listen", "127.0.0.1:0"],
        vec!["gateway", "--listen", "[::1]:0"],
    ] {
        let mut gateway = project.spawn(&args);
        let address = gateway.address();
        assert!(address.ip().is_loopback());
        assert_ne!(address.port(), 0);
        assert!(TcpListener::bind(address).is_err());
        assert!(gateway.child.try_wait().unwrap().is_none());
        gateway.stop();
        assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());
        let reused = TcpListener::bind(address).expect("shutdown must release the port");
        assert_eq!(reused.local_addr().unwrap(), address);
        assert_eq!(gateway.error(), "");
    }
    assert!(!project.0.join(".tessbit").exists());
}

#[test]
fn non_loopback_is_rejected_before_bind_and_bad_arguments_are_usage_errors() {
    let project = Project::new();
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    for ip in [
        "0.0.0.0",
        "192.0.2.1",
        "[::]",
        "[2001:db8::1]",
        "[::ffff:127.0.0.1]",
    ] {
        let address = format!("{ip}:{port}");
        let mut gateway = project.spawn(&["gateway", "--listen", &address]);
        assert_eq!(gateway.wait().code(), Some(1));
        assert_eq!(gateway.output(), "");
        assert_eq!(
            gateway.error(),
            "tessbit: Gateway listen address must be loopback\n"
        );
    }
    for args in [
        vec!["gateway", "--listen"],
        vec!["gateway", "--listen", "localhost:0"],
        vec!["gateway", "--listen", "127.0.0.1:65536"],
        vec![
            "gateway",
            "--listen",
            "127.0.0.1:0",
            "--listen",
            "127.0.0.1:0",
        ],
        vec!["gateway", "--background"],
    ] {
        let mut gateway = project.spawn(&args);
        assert_eq!(gateway.wait().code(), Some(2));
        assert_eq!(gateway.output(), "");
        assert!(gateway.error().starts_with("Usage: tessbit "));
    }
    let address = occupied.local_addr().unwrap().to_string();
    let mut gateway = project.spawn(&["gateway", "--listen", &address]);
    assert_eq!(gateway.wait().code(), Some(1));
    assert_eq!(gateway.output(), "");
    assert!(!gateway.error().is_empty());
    assert!(!project.0.join(".tessbit").exists());
}

#[test]
fn filter_and_stats_work_with_gateway_off_and_an_occupied_loopback_port() {
    let project = Project::new();
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    project.ok(&["init"], b"");
    for (args, input, expected) in [
        (vec!["filter"], "pass\n", "pass\n"),
        (
            vec!["filter", "--mode", "logs"],
            "same line\nsame line\n",
            "same line ×2\n",
        ),
        (
            vec!["filter", "--mode", "json"],
            "{ \"a\": 1 }",
            "{\"a\":1}",
        ),
    ] {
        assert_eq!(project.ok(&args, input.as_bytes()), expected);
    }
    let report: serde_json::Value =
        serde_json::from_str(&project.ok(&["stats", "--json"], b"")).unwrap();
    assert_eq!(report["total"]["calls"], 3);
    assert_eq!(report["filters"].as_array().unwrap().len(), 3);
    assert!(project.ok(&["stats"], b"").contains("pass"));
    assert!(TcpListener::bind(occupied.local_addr().unwrap()).is_err());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn streaming_filter_has_no_tcp_listener() {
    let project = Project::new();
    let mut filter = project.spawn(&["filter"]);
    filter
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"still offline\n")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while filter.output() != "still offline\n" {
        assert!(filter.child.try_wait().unwrap().is_none());
        assert!(
            Instant::now() < deadline,
            "filter must stream without Gateway"
        );
        thread::sleep(Duration::from_millis(10));
    }
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/usr/sbin/lsof")
            .args([
                "-nP",
                "-a",
                "-p",
                &filter.child.id().to_string(),
                "-iTCP",
                "-sTCP:LISTEN",
                "-Fn",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
    #[cfg(target_os = "linux")]
    {
        let process = PathBuf::from(format!("/proc/{}", filter.child.id()));
        let sockets: Vec<_> = fs::read_dir(process.join("fd"))
            .unwrap()
            .map(|entry| fs::read_link(entry.unwrap().path()).unwrap())
            .collect();
        for table in ["net/tcp", "net/tcp6"] {
            for row in fs::read_to_string(process.join(table))
                .unwrap()
                .lines()
                .skip(1)
            {
                let columns: Vec<_> = row.split_whitespace().collect();
                if columns[3] == "0A" {
                    let socket = PathBuf::from(format!("socket:[{}]", columns[9]));
                    assert!(
                        !sockets.contains(&socket),
                        "filter owns TCP listener: {row}"
                    );
                }
            }
        }
    }
    drop(filter.child.stdin.take());
    assert!(filter.wait().success());
    assert_eq!(filter.output(), "still offline\n");
    assert_eq!(filter.error(), "");
    assert!(!project.0.join(".tessbit").exists());
}

#[cfg(unix)]
#[test]
fn ctrl_c_releases_ipv4_and_ipv6_ports() {
    use std::os::unix::process::ExitStatusExt;

    let project = Project::new();
    for listen in ["127.0.0.1:0", "[::1]:0"] {
        let mut gateway = project.spawn_with_sigint(&["gateway", "--listen", listen], 0);
        let address = gateway.address();
        assert!(
            Command::new("/bin/kill")
                .args(["-INT", &gateway.child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(gateway.wait().signal(), Some(2));
        assert!(TcpListener::bind(address).is_ok());
        assert_eq!(gateway.error(), "");
    }
}

#[cfg(unix)]
#[test]
fn cleanup_reaps_children_that_inherit_ignored_sigint() {
    let project = Project::new();
    let mut gateway = project.spawn_with_sigint(&["gateway"], 1);
    let address = gateway.address();
    assert!(
        Command::new("/bin/kill")
            .args(["-INT", &gateway.child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    thread::sleep(Duration::from_millis(100));
    assert!(gateway.child.try_wait().unwrap().is_none());
    gateway.stop();
    assert!(gateway.child.try_wait().unwrap().is_some());
    assert!(TcpListener::bind(address).is_ok());

    let mut gateway = project.spawn_with_sigint(&["gateway"], 1);
    let address = gateway.address();
    let pid = gateway.child.id();
    drop(gateway);
    assert!(TcpListener::bind(address).is_ok());
    assert!(
        !Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn gateway_without_configuration_rejects_requests_and_keeps_running() {
    let project = Project::new();
    let mut gateway = project.spawn(&["gateway"]);
    let response = exchange(
        gateway.address(),
        b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert_eq!(response, UNAUTHORIZED);
    assert!(gateway.child.try_wait().unwrap().is_none());
    gateway.stop();
}

const UNAUTHORIZED: &str =
    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 13\r\nConnection: close\r\n\r\nUnauthorized\n";
const BAD_REQUEST: &str =
    "HTTP/1.1 400 Bad Request\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Request\n";
const BAD_GATEWAY: &str =
    "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 12\r\nConnection: close\r\n\r\nBad Gateway\n";
const ACCEPTED: &str = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";

const UPSTREAM_TOKEN: &str = "synthetic-upstream-secret-TB61";
const INJECTED_TOKEN: &str = "synthetic-injected-secret-TB61";

fn assert_no_connection(listener: &TcpListener) {
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "unexpected upstream connection"
    );
}

// Authentication-only tests share the production gate with a synthetic handler.
fn serve_authenticated_connection(
    connection: &mut TcpStream,
    token: Option<&str>,
    handler: &mut impl FnMut(&[u8]),
) {
    gateway::serve_connection(connection, token, &|| Duration::ZERO, &mut |request| {
        handler(request);
        Ok(gateway::ProviderResponse {
            status: 204,
            body: Box::new(std::io::empty()),
        })
    });
}

// This adapter consumes only Gateway's constructed destination and wire bytes.
// It performs one raw exchange and returns the actual status, including 3xx.
// Routing, credentials and redirect policy are all owned by src/gateway.rs.
fn loopback_exchange(
    prepared: &gateway::ProviderRequest<'_>,
) -> Result<gateway::ProviderResponse, ()> {
    let (authority, tls, bytes) = prepared.wire_parts();
    let address: SocketAddr = authority.parse().map_err(|_| ())?;
    assert!(address.ip().is_loopback());
    assert!(!tls, "these tests never use external or TLS services");
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(|_| ())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|_| ())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|_| ())?;
    stream.write_all(bytes).map_err(|_| ())?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= 16 * 1024 {
            return Err(());
        }
        let mut byte = [0];
        stream.read_exact(&mut byte).map_err(|_| ())?;
        head.push(byte[0]);
    }
    let status = std::str::from_utf8(&head)
        .map_err(|_| ())?
        .split_whitespace()
        .nth(1)
        .ok_or(())?
        .parse()
        .map_err(|_| ())?;
    Ok(gateway::ProviderResponse {
        status,
        body: Box::new(std::io::empty()),
    })
}

fn receive_mock_request(listener: &TcpListener) -> (TcpStream, Vec<u8>) {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "upstream request did not arrive");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("mock accept failed: {error}"),
        }
    };
    // Accepted sockets can inherit O_NONBLOCK on macOS. Only accept uses polling;
    // the bounded request reader must use blocking I/O with its timeout.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        assert!(bytes.len() < 16 * 1024);
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let length: usize = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then_some(value.trim())
        })
        .unwrap()
        .parse()
        .unwrap();
    let offset = bytes.len();
    bytes.resize(offset + length, 0);
    stream.read_exact(&mut bytes[offset..]).unwrap();
    (stream, bytes)
}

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
    let local_request = request("", "{}"); // Already-authenticated handler input.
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
    // A configured provider now receives exactly one request from the CLI.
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
    running.stop();
    assert_eq!(running.error(), "");
    mock.join().unwrap();
    assert_no_connection(&other);
    assert_eq!(fs::read(database).unwrap(), before);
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

fn exchange(address: SocketAddr, request: &[u8]) -> String {
    let mut connection = TcpStream::connect_timeout(&address, Duration::from_secs(3)).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    connection
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    connection.write_all(request).unwrap();
    let mut response = Vec::new();
    loop {
        let mut buffer = [0; 1024];
        match connection.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => response.extend_from_slice(&buffer[..n]),
            // Closing with unread rejected input can reset TCP after the response.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(e) => panic!("response read failed: {e}"),
        }
    }
    String::from_utf8(response).unwrap()
}

fn request(headers: &str, body: &str) -> String {
    format!(
        "POST /local HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
}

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

#[cfg(target_os = "macos")]
#[test]
fn filter_and_stats_never_bind_even_when_network_binding_is_denied() {
    fn sandbox() -> Command {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command.args([
            "-p",
            "(version 1)(allow default)(deny network-bind)",
            env!("CARGO_BIN_EXE_tessbit"),
        ]);
        command
    }

    let project = Project::new();
    let mut denied = project.spawn_command(sandbox(), &["gateway"]);
    assert_eq!(denied.wait().code(), Some(1));
    assert_eq!(denied.output(), "");
    assert!(!denied.error().is_empty());

    project.ok(&["init"], b"");
    for (args, input) in [
        (vec!["filter"], "offline\n"),
        (vec!["filter", "--mode", "logs"], "offline\n"),
        (vec!["filter", "--mode", "json"], "{ \"a\": 1 }"),
        (vec!["stats"], ""),
        (vec!["stats", "--daily", "--json"], ""),
    ] {
        let mut running = project.spawn_command(sandbox(), &args);
        running
            .child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        assert!(running.wait().success(), "{}", running.error());
        assert_eq!(running.error(), "");
        assert!(!running.output().contains("Gateway listening"));
    }
}

#[path = "gateway/forwarding.rs"]
mod forwarding;
#[path = "gateway/streaming.rs"]
mod streaming;
