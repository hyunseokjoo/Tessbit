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
// Routing, credentials and redirect policy are all owned by src/gateway/provider.rs.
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

#[path = "gateway/authentication.rs"]
mod authentication;
#[path = "gateway/forwarding.rs"]
mod forwarding;
#[path = "gateway/listener.rs"]
mod listener;
#[path = "gateway/provider.rs"]
mod provider;
#[path = "gateway/streaming.rs"]
mod streaming;
