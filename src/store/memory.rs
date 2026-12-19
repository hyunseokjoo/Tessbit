use super::Workspace;
use crate::Result;
use sqlx_core::{
    connection::Connection, query::query, query_as::query_as, query_scalar::query_scalar,
};
use sqlx_sqlite::SqliteConnection;

impl Workspace {
    /// Saves one explicit note in the memory space this worktree selected and
    /// returns its ID. Blank (including zero-width-only) notes and NUL are
    /// rejected before the database is opened.
    pub async fn add_note(&self, body: &str) -> Result<i64> {
        // SQLite's length() stops at NUL, so the schema CHECK would reject it with a raw error.
        if body.contains('\0') {
            return Err("memory note must not contain NUL".into());
        }
        let invisible = |c: char| {
            c.is_whitespace() || matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')
        };
        if body.chars().all(invisible) {
            return Err("memory note is empty".into());
        }
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        // One statement: the selection read and the insert cannot interleave with a switch.
        let id: Option<i64> = query_scalar(
            "INSERT INTO memory_note(project_id, space_id, body)
             SELECT project_id, space_id, ? FROM scope_memory_space WHERE scope_id = ?
             RETURNING id",
        )
        .bind(body)
        .bind(self.scope_id())
        .fetch_optional(&mut conn)
        .await?;
        Ok(id.ok_or("no memory space is selected here; run tessbit init in a project")?)
    }
}

const SEARCH_LIMIT: i64 = 5;
const EXCERPT_CHARS: usize = 240;
/// `snippet` wraps each hit in these, so the excerpt can be cut around it.
const HIT_START: char = '\u{1}';
const HIT_END: char = '\u{2}';

impl Workspace {
    /// Up to five notes of this worktree's selected space that match `query`
    /// as plain text, best BM25 score first and ties by ID, each with a
    /// one-line excerpt of at most 240 characters.
    pub async fn search_notes(&self, query: &str) -> Result<Vec<(i64, String)>> {
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        // The whole query is one quoted phrase, so `*`, `OR` and quotes stay literal.
        let phrase = format!("\"{}\"", query.replace('"', "\"\""));
        let mut found = self.matching(&mut conn, &phrase).await?;
        // `SessionStart에서` is one token; retry a lone ASCII identifier as a prefix.
        let mut chars = query.chars();
        let identifier = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric())
            && query.len() >= 3;
        if found.is_empty() && identifier {
            found = self.matching(&mut conn, &format!("{phrase} *")).await?;
        }
        Ok(found
            .into_iter()
            .map(|(id, snippet)| (id, excerpt(&snippet)))
            .collect())
    }

    async fn matching(
        &self,
        conn: &mut SqliteConnection,
        fts_query: &str,
    ) -> Result<Vec<(i64, String)>> {
        // Space filter comes before LIMIT, so other spaces never push results out.
        Ok(query_as(
            "SELECT note.id, snippet(memory_note_fts, 0, char(1), char(2), '…', 64)
             FROM memory_note_fts
             JOIN memory_note AS note ON note.id = memory_note_fts.rowid
             JOIN scope_memory_space AS chosen
               ON chosen.project_id = note.project_id AND chosen.space_id = note.space_id
             WHERE memory_note_fts MATCH ? AND chosen.scope_id = ?
             ORDER BY bm25(memory_note_fts), note.id
             LIMIT ?",
        )
        .bind(fts_query)
        .bind(self.scope_id())
        .bind(SEARCH_LIMIT)
        .fetch_all(conn)
        .await?)
    }
}

/// One line of at most 240 characters that keeps the first hit, with `…`
/// marking text cut on either side.
fn excerpt(marked: &str) -> String {
    let line = marked.split_whitespace().collect::<Vec<_>>().join(" ");
    let hit = line.chars().position(|c| c == HIT_START).unwrap_or(0);
    let chars: Vec<char> = line
        .chars()
        .filter(|&c| c != HIT_START && c != HIT_END)
        .collect();
    if chars.len() <= EXCERPT_CHARS {
        return chars.into_iter().collect();
    }
    // A third of the window is context before the hit, unless the note ends sooner.
    let start = hit
        .saturating_sub(EXCERPT_CHARS / 3)
        .min(chars.len() - EXCERPT_CHARS);
    let end = start + EXCERPT_CHARS;
    let (from, to) = (
        start + usize::from(start > 0),
        end - usize::from(end < chars.len()),
    );
    let mut text = String::from(if start > 0 { "…" } else { "" });
    text.extend(&chars[from..to]);
    if end < chars.len() {
        text.push('…');
    }
    text
}

impl Workspace {
    /// Selects `name` as this worktree's memory space, creating it empty the
    /// first time. Other worktrees keep their own selection; reselecting a
    /// space keeps its notes. An invalid name changes nothing.
    pub async fn switch_space(&self, name: &str) -> Result<()> {
        if name.trim().is_empty()
            || name
                .chars()
                .any(|c| matches!(c, '/' | '\\') || c.is_control())
        {
            return Err("memory space name must be non-empty without path separators".into());
        }
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        query(
            "INSERT INTO memory_space(project_id, name)
             SELECT project_id, ? FROM scope_memory_space WHERE scope_id = ?
             ON CONFLICT(project_id, name) DO NOTHING",
        )
        .bind(name)
        .bind(self.scope_id())
        .execute(&mut *tx)
        .await?;
        let switched = query(
            "UPDATE scope_memory_space SET space_id = (
                 SELECT id FROM memory_space
                 WHERE project_id = scope_memory_space.project_id AND name = ?)
             WHERE scope_id = ?",
        )
        .bind(name)
        .bind(self.scope_id())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if switched == 0 {
            return Err("no memory space is selected here; run tessbit init in a project".into());
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_is_one_line_and_cut_on_char_boundaries() {
        assert_eq!(excerpt("a\n  \u{1}b\u{2}\tc "), "a b c");
        let exact = "가".repeat(EXCERPT_CHARS);
        assert_eq!(excerpt(&exact), exact);
        let long = excerpt(&"가".repeat(EXCERPT_CHARS + 1));
        assert_eq!(long.chars().count(), EXCERPT_CHARS);
        assert!(long.ends_with("가…"));
    }

    #[test]
    fn excerpt_keeps_a_hit_far_into_the_note() {
        for (before, after) in [(1000, 1000), (1000, 3), (3, 1000)] {
            let marked = format!(
                "{} \u{1}needle\u{2} {}",
                "앞".repeat(before),
                "뒤".repeat(after)
            );
            let text = excerpt(&marked);
            assert!(text.contains("needle"), "{before}/{after}: {text}");
            assert_eq!(text.chars().count(), EXCERPT_CHARS);
            assert_eq!(text.starts_with('…'), before > 100);
            assert_eq!(text.ends_with('…'), after > 200);
        }
    }
}
