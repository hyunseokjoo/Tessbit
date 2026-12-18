use super::*;
use crate::gateway::ModelProvider;
use std::{
    fs::{self, File},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::Instant,
};

// Python's standard-library TLS server keeps production Cargo dependencies lean.
// The fixture key is public synthetic test material, never a real credential.
const SERVER: &str = r#"
import socket, ssl, sys
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[1], sys.argv[2])
listener = socket.socket()
listener.bind(('127.0.0.1', 0))
listener.listen(2)
listener.settimeout(5)
print(listener.getsockname()[1], flush=True)
connection, _ = listener.accept()
connection.settimeout(5)
try:
    with context.wrap_socket(connection, server_side=True) as stream:
        request = b''
        while b'\r\n\r\n' not in request:
            request += stream.recv(1)
        size = next(int(line.split(b':', 1)[1]) for line in request.split(b'\r\n') if line.lower().startswith(b'content-length:'))
        while size:
            size -= len(stream.recv(size))
        stream.sendall(b'HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n\x00\xffx')
except ssl.SSLError:
    pass
listener.settimeout(0.2)
try:
    listener.accept()
    sys.exit(1)
except socket.timeout:
    pass
"#;

struct Mock {
    child: Child,
    root: PathBuf,
    port: u16,
}

impl Mock {
    fn start() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-tb27-tls-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let cert = root.join("localhost.pem");
        let key = root.join("localhost-key.pem");
        fs::write(
            &cert,
            include_bytes!("../../tests/gateway/fixtures/localhost.pem"),
        )
        .unwrap();
        fs::write(
            &key,
            include_bytes!("../../tests/gateway/fixtures/localhost-key.pem"),
        )
        .unwrap();
        let ready = root.join("ready");
        let mut child = Command::new("/usr/bin/python3")
            .arg("-c")
            .arg(SERVER)
            .arg(cert)
            .arg(key)
            .env_clear()
            .env("HOME", &root)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(File::create(&ready).unwrap())
            .stderr(Stdio::null())
            .spawn()
            .expect("Python 3 standard library is needed for the local TLS mock");
        let deadline = Instant::now() + Duration::from_secs(5);
        let port = loop {
            if let Ok(port) = fs::read_to_string(&ready).unwrap().trim().parse() {
                break port;
            }
            if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&root);
                panic!("local TLS mock failed to start");
            }
            thread::sleep(Duration::from_millis(10));
        };
        Self { child, root, port }
    }

    fn finish(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "TLS transport retried or mock failed");
                return;
            }
            assert!(Instant::now() < deadline, "TLS mock did not finish");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn actual_tls_transport_verifies_certificate_chain_and_hostname() {
    for (trust_fixture, host, succeeds) in [
        (false, "localhost", false),
        (true, "localhost", true),
        (true, "127.0.0.1", false),
    ] {
        let mut mock = Mock::start();
        let transport = if trust_fixture {
            let root = reqwest::Certificate::from_pem(include_bytes!(
                "../../tests/gateway/fixtures/root.pem"
            ))
            .unwrap();
            Transport(
                Transport::builder(UPSTREAM_TIMEOUT)
                    .add_root_certificate(root)
                    .build()
                    .unwrap(),
            )
        } else {
            Transport::new().unwrap()
        };
        let provider = ModelProvider::new(
            &format!("https://{host}:{}/fixed", mock.port),
            "synthetic-TB27-token",
        )
        .unwrap();
        let prepared = provider
            .prepare(b"POST /local HTTP/1.1\r\nHost: localhost\r\n\r\n{\"stream\":false}")
            .unwrap();
        let (authority, tls, wire) = prepared.wire_parts();
        assert_eq!(authority, format!("{host}:{}", mock.port));
        assert!(tls);
        assert!(wire.starts_with(b"POST /fixed HTTP/1.1\r\n"));
        let result = prepared.send_once(|prepared| transport.exchange(prepared));
        if succeeds {
            let mut response = result.unwrap();
            let mut body = Vec::new();
            response.body.read_to_end(&mut body).unwrap();
            assert_eq!((response.status, body), (200, vec![0, 255, b'x']));
        } else {
            assert_eq!(result.err(), Some(ProviderError::Transport));
        }
        mock.finish();
    }
}

#[test]
fn slow_upstream_relays_within_the_total_limit_and_fails_past_it() {
    use std::io::{Read, Write};
    assert!(UPSTREAM_TIMEOUT >= Duration::from_secs(600));
    // Shortened limits: the first stands in for the new limit, the second for the old one.
    for (limit, relays) in [
        (Duration::from_secs(5), true),
        (Duration::from_millis(300), false),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            thread::sleep(Duration::from_millis(1200));
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        });
        let transport = Transport(Transport::builder(limit).build().unwrap());
        let provider =
            ModelProvider::new(&format!("http://{address}/fixed"), "synthetic-TB27-token").unwrap();
        let prepared = provider
            .prepare(b"POST /local HTTP/1.1\r\nHost: localhost\r\n\r\n{\"stream\":false}")
            .unwrap();
        let result = prepared.send_once(|prepared| transport.exchange(prepared));
        if relays {
            let mut response = result.unwrap();
            let mut body = Vec::new();
            response.body.read_to_end(&mut body).unwrap();
            assert_eq!((response.status, body), (200, b"ok".to_vec()));
        } else {
            assert_eq!(result.err(), Some(ProviderError::Transport));
        }
        server.join().unwrap();
    }
}
