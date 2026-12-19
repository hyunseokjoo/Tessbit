use futures_executor::block_on;
use sqlx_core::{
    connection::{ConnectOptions, Connection},
    query_as::query_as,
    query_scalar::query_scalar,
};
use sqlx_sqlite::{SqliteConnectOptions, SqliteConnection};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};
use tessbit::Workspace;

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "tessbit-memory-notes-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("work")).unwrap();
        Self(root)
    }

    fn workspace(&self) -> Workspace {
        Workspace::new(&self.0.join("work"), &self.0).unwrap()
    }

    fn tessbit(&self, args: &[&str], stdin: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tessbit"))
            .args(args)
            .current_dir(self.0.join("work"))
            .env_clear()
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        child.wait_with_output().unwrap()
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

async fn count(conn: &mut SqliteConnection) -> i64 {
    query_scalar("SELECT count(*) FROM memory_note")
        .fetch_one(conn)
        .await
        .unwrap()
}

#[test]
fn cli_prints_only_a_new_id_per_note_and_rejects_blank_input() {
    let home = Home::new();
    assert!(home.tessbit(&["init"], b"").status.success());

    let mut ids = Vec::new();
    for note in ["Use FTS5 for search.\n", "결정: default 공간부터 시작"] {
        let out = home.tessbit(&["memory", "add"], note.as_bytes());
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        let id: i64 = stdout.strip_suffix('\n').unwrap().parse().unwrap();
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);

    let zero_width = "\u{200B}\u{FEFF} \u{2060}";
    for bad in [
        &b" \n\t "[..],
        b"",
        b"\xff\xfe note",
        b"\0starts with NUL",
        zero_width.as_bytes(),
    ] {
        let out = home.tessbit(&["memory", "add"], bad);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("CHECK"));
    }
    block_on(async {
        let mut conn = home.connect().await;
        assert_eq!(count(&mut conn).await, 2);
        conn.close().await.unwrap();
    });
}

#[test]
fn note_survives_reopen_in_the_selected_space_of_the_project() {
    let home = Home::new();
    let ws = home.workspace();
    block_on(async {
        assert!(ws.add_note("before init").await.is_err());
        ws.init().await.unwrap();
        let body = "첫 줄\n  second line keeps its indent\n";
        let id = ws.add_note(body).await.unwrap();
        assert!(ws.add_note(" \n ").await.is_err());

        // A fresh handle reads what the first one stored.
        let mut conn = home.connect().await;
        let (project, space, stored, created): (String, String, String, i64) = query_as(
            "SELECT note.project_id, space.name, note.body, note.created_at
             FROM memory_note AS note
             JOIN memory_space AS space ON space.id = note.space_id
             JOIN scope_memory_space AS chosen
               ON chosen.space_id = note.space_id AND chosen.project_id = note.project_id
             WHERE note.id = ? AND chosen.scope_id = ?",
        )
        .bind(id)
        .bind(home.workspace().scope_id())
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(project, home.workspace().project_id());
        assert_eq!(space, "default");
        assert_eq!(stored, body);
        assert!(created > 1_700_000_000);
        assert_eq!(count(&mut conn).await, 1);
        conn.close().await.unwrap();
    });
}

#[test]
fn directory_without_a_memory_space_stores_nothing() {
    let home = Home::new();
    // A broken Git marker leaves the project unverified, so init selects no space.
    fs::write(home.0.join("work/.git"), "not a gitdir").unwrap();
    let ws = home.workspace();
    block_on(async {
        ws.init().await.unwrap();
        assert!(ws.add_note("orphan").await.is_err());
        assert!(ws.switch_space("side").await.is_err());
        let mut conn = home.connect().await;
        assert_eq!(count(&mut conn).await, 0);
        let spaces: i64 = query_scalar("SELECT count(*) FROM memory_space")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(spaces, 0);
        conn.close().await.unwrap();
    });
}
