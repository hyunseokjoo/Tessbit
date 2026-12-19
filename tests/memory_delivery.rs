use futures_executor::block_on;
use sqlx_core::{
    connection::{ConnectOptions, Connection},
    query::query,
    query_scalar::query_scalar,
};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use tessbit::Workspace;

const CLAUDE: Option<&str> = Some("claude");

/// A directory project in `work`, initialized, with its default space selected.
struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-memory-delivery-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("work")).unwrap();
        let home = Self(root);
        block_on(home.ws().init()).unwrap();
        home
    }

    fn ws(&self) -> Workspace {
        Workspace::new(&self.0.join("work"), &self.0).unwrap()
    }

    fn pin(&self, body: &str) -> i64 {
        let id = block_on(self.ws().add_note(body)).unwrap();
        block_on(self.ws().pin_note(id)).unwrap();
        id
    }

    fn deliver(&self, session: Option<&str>) -> Option<String> {
        block_on(self.ws().deliver_pinned(CLAUDE, session)).unwrap()
    }

    async fn connect(&self) -> SqliteConnection {
        SqliteConnectOptions::new()
            .filename(self.0.join(".tessbit/tessbit.db"))
            .connect()
            .await
            .unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn first_start_event_gets_the_preview_and_repeats_get_nothing() {
    let home = Home::new();
    home.pin("결정: 고정 메모는 세션당 한 번만 전달한다");
    // Previewing never spends the delivery.
    let preview = block_on(home.ws().pinned_context()).unwrap().unwrap();
    assert_eq!(
        block_on(home.ws().pinned_context()).unwrap(),
        Some(preview.clone())
    );

    assert_eq!(home.deliver(Some("session-a")), Some(preview.clone()));
    assert_eq!(home.deliver(Some("session-a")), None);

    // Switching space and pinning there still does not re-deliver to the same session.
    block_on(home.ws().switch_space("side")).unwrap();
    let side = home.pin("side space note");
    assert_eq!(home.deliver(Some("session-a")), None);
    let fresh = home.deliver(Some("session-b")).unwrap();
    assert!(fresh.starts_with(&format!("<tessbit-memory note=\"{side}\"")));
    // Another agent with the same external ID is a different session.
    assert!(
        block_on(home.ws().deliver_pinned(Some("codex"), Some("session-a")))
            .unwrap()
            .is_some()
    );
}

#[test]
fn nothing_is_sent_without_a_session_id_or_a_pin() {
    let home = Home::new();
    let id = home.pin("pinned body");
    for missing in [None, Some(""), Some("  ")] {
        assert_eq!(home.deliver(missing), None);
    }
    assert_eq!(
        block_on(home.ws().deliver_pinned(None, Some("session-a"))).unwrap(),
        None
    );

    block_on(home.ws().unpin_note()).unwrap();
    assert_eq!(home.deliver(Some("session-a")), None);
    // Nothing was claimed, so a pin made later in the same session is still sent once.
    block_on(home.ws().pin_note(id)).unwrap();
    assert!(home.deliver(Some("session-a")).is_some());
    assert_eq!(home.deliver(Some("session-a")), None);

    block_on(async {
        let mut conn = home.connect().await;
        let sessions: i64 = query_scalar("SELECT count(*) FROM local_session")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(sessions, 1);
        conn.close().await.unwrap();
    });
}

#[test]
fn database_problems_return_an_error_not_a_body() {
    let home = Home::new();
    home.pin("pinned body");
    block_on(async {
        let mut conn = home.connect().await;
        query("PRAGMA user_version = 99")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
    });
    assert!(block_on(home.ws().deliver_pinned(CLAUDE, Some("session-a"))).is_err());

    let uninitialized = std::env::temp_dir().join(format!(
        "tessbit-memory-delivery-none-{}",
        std::process::id()
    ));
    fs::create_dir_all(&uninitialized).unwrap();
    let ws = Workspace::new(&uninitialized, &uninitialized).unwrap();
    assert!(block_on(ws.deliver_pinned(CLAUDE, Some("session-a"))).is_err());
    fs::remove_dir_all(uninitialized).unwrap();
}

struct Peer(Child);

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "child process timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn delivery_child() {
    let Some(root) = std::env::var_os("TESSBIT_DELIVERY_TEST_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let peer = std::env::var("TESSBIT_DELIVERY_TEST_PEER").unwrap();
    let session = std::env::var("TESSBIT_DELIVERY_TEST_SESSION").unwrap();
    let ws = Workspace::new(&root.join("work"), &root).unwrap();
    fs::write(root.join(format!("ready-{peer}")), b"ready").unwrap();
    std::io::stdin().read_exact(&mut [0]).unwrap();
    let sent = block_on(ws.deliver_pinned(CLAUDE, Some(&session))).unwrap();
    fs::write(root.join(format!("sent-{peer}")), sent.unwrap_or_default()).unwrap();
}

#[test]
fn two_processes_deliver_exactly_once() {
    let home = Home::new();
    home.pin("동시 시작 이벤트에서도 한 번만");
    let preview = block_on(home.ws().pinned_context()).unwrap().unwrap();
    for round in 0..3 {
        let session = format!("synthetic-start-{round}");
        let mut peers: Vec<_> = (0..2)
            .map(|peer| {
                let child = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "delivery_child", "--nocapture"])
                    .env_clear()
                    .env("HOME", &home.0)
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    .env("TESSBIT_DELIVERY_TEST_ROOT", &home.0)
                    .env("TESSBIT_DELIVERY_TEST_PEER", format!("{round}-{peer}"))
                    .env("TESSBIT_DELIVERY_TEST_SESSION", &session)
                    .current_dir(home.0.join("work"))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap();
                Peer(child)
            })
            .collect();
        wait_until(|| (0..2).all(|peer| home.0.join(format!("ready-{round}-{peer}")).exists()));
        for peer in &mut peers {
            peer.0.stdin.take().unwrap().write_all(b"x").unwrap();
        }
        for peer in &mut peers {
            wait_until(|| peer.0.try_wait().unwrap().is_some());
            assert!(peer.0.wait().unwrap().success());
        }
        let mut sent: Vec<String> = (0..2)
            .map(|peer| fs::read_to_string(home.0.join(format!("sent-{round}-{peer}"))).unwrap())
            .collect();
        sent.sort();
        assert_eq!(sent, ["".to_owned(), preview.clone()]);
    }
}
