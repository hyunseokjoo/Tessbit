use super::Workspace;
use crate::Result;
use sqlx_core::query::query;

impl Workspace {
    /// Record how one Gateway model request ended: no request body, header or
    /// credential, only its local id, outcome, upstream status, duration and
    /// time to first text (None when unmeasured).
    /// A repeated end event for the same id is ignored. Without an initialized
    /// database nothing is recorded. Returns whether a row was added.
    pub async fn record_gateway_request(
        &self,
        request_id: &str,
        outcome: &str,
        status: Option<u16>,
        total_ms: u64,
        first_text_ms: Option<u64>,
    ) -> Result<bool> {
        // Gateway records in its accept loop: a busy database must not stall
        // the next request, so give up after a short wait (stats are best effort).
        let busy = std::time::Duration::from_millis(250);
        let Some(mut conn) = self.existing_waiting(busy).await? else {
            return Ok(false);
        };
        let result = query(
            "INSERT INTO gateway_request(scope_id, request_id, occurred_at, outcome, status,
                                         total_ms, first_text_ms)
             VALUES (?, ?, CAST(strftime('%s','now') AS INTEGER), ?, ?, ?, ?)
             ON CONFLICT(scope_id, request_id) DO NOTHING",
        )
        .bind(self.scope_id())
        .bind(request_id)
        .bind(outcome)
        .bind(status)
        .bind(i64::try_from(total_ms)?)
        .bind(first_text_ms.map(i64::try_from).transpose()?)
        .execute(&mut conn)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
