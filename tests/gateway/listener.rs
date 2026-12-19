use super::*;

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
