use super::Workspace;
use crate::Result;
use sqlx_core::query_scalar::query_scalar;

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
