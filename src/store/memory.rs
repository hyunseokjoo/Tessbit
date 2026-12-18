use super::Workspace;
use crate::Result;
use sqlx_core::{query_as::query_as, query_scalar::query_scalar};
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
            "SELECT note.id, snippet(memory_note_fts, 0, '', '', '…', 64)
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

/// Whitespace collapsed to single spaces; longer text ends in `…` within the limit.
fn excerpt(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(EXCERPT_CHARS - 1) {
        Some((cut, _)) if line[cut..].chars().count() > 1 => format!("{}…", &line[..cut]),
        _ => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_is_one_line_and_cut_on_char_boundaries() {
        assert_eq!(excerpt("a\n  b\tc "), "a b c");
        let exact = "가".repeat(EXCERPT_CHARS);
        assert_eq!(excerpt(&exact), exact);
        let long = excerpt(&"가".repeat(EXCERPT_CHARS + 1));
        assert_eq!(long.chars().count(), EXCERPT_CHARS);
        assert!(long.ends_with("가…"));
    }
}
