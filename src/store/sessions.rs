use super::Workspace;
use crate::Result;
use sqlx_core::{connection::Connection, query::query, query_scalar::query_scalar};

impl Workspace {
    /// Find or create a local session in this initialized workspace's scope.
    ///
    /// Missing or whitespace-only identifiers return `None` without opening the
    /// database. Nonblank identifiers are opaque, case-sensitive values; leading
    /// and trailing whitespace is preserved. Only the scope, agent kind and
    /// external session ID are stored. No conversation content is accepted.
    /// Concurrent callers using the same database and key receive the same ID.
    pub async fn local_session(
        &self,
        agent: Option<&str>,
        external_id: Option<&str>,
    ) -> Result<Option<i64>> {
        let (Some(agent), Some(external_id)) = (agent, external_id) else {
            return Ok(None);
        };
        if agent.trim().is_empty() || external_id.trim().is_empty() {
            return Ok(None);
        }
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        query(
            "INSERT INTO local_session(scope_id, agent, external_id) VALUES (?, ?, ?)
             ON CONFLICT(scope_id, agent, external_id) DO NOTHING",
        )
        .bind(self.scope_id())
        .bind(agent)
        .bind(external_id)
        .execute(&mut *tx)
        .await?;
        let id = query_scalar(
            "SELECT id FROM local_session WHERE scope_id = ? AND agent = ? AND external_id = ?",
        )
        .bind(self.scope_id())
        .bind(agent)
        .bind(external_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(id))
    }
}
