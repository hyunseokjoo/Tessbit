use super::Workspace;
use crate::Result;
use sqlx_core::{connection::Connection, query::query, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnection;

impl Workspace {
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
        let id = self.session_id(&mut tx, agent, external_id).await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    pub(super) async fn session_id(
        &self,
        tx: &mut SqliteConnection,
        agent: &str,
        external_id: &str,
    ) -> Result<i64> {
        query(
            "INSERT INTO local_session(scope_id, agent, external_id) VALUES (?, ?, ?)
             ON CONFLICT(scope_id, agent, external_id) DO NOTHING",
        )
        .bind(self.scope_id())
        .bind(agent)
        .bind(external_id)
        .execute(&mut *tx)
        .await?;
        Ok(query_scalar(
            "SELECT id FROM local_session WHERE scope_id = ? AND agent = ? AND external_id = ?",
        )
        .bind(self.scope_id())
        .bind(agent)
        .bind(external_id)
        .fetch_one(&mut *tx)
        .await?)
    }
}
