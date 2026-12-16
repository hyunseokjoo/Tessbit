use super::Workspace;
use crate::{ResponseUsage, Result, TokenStats, UsageStats};
use sqlx_core::{query::query, row::Row};
use sqlx_sqlite::SqliteConnection;

impl Workspace {
    pub async fn import(&self, response: &ResponseUsage) -> Result<bool> {
        response.validate()?;
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        let result = query(
            "INSERT INTO usage(scope_id, response_id, occurred_at, provider, model,
                              input_tokens, cached_tokens, output_tokens)
             VALUES (?, ?, coalesce(?, CAST(strftime('%s','now') AS INTEGER)), ?, ?, ?, ?, ?)
             ON CONFLICT(scope_id, response_id) DO NOTHING",
        )
        .bind(&self.scope)
        .bind(&response.id)
        .bind(response.created_at)
        .bind(&response.provider)
        .bind(&response.model)
        .bind(response.usage.input_tokens)
        .bind(response.cached())
        .bind(response.usage.output_tokens)
        .execute(&mut conn)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub(super) async fn usage(
        &self,
        conn: &mut SqliteConnection,
        daily: bool,
    ) -> Result<Vec<UsageStats>> {
        // SQLite's SUM skips NULL. A partial sum would understate the group's usage.
        let rows = query(
            "SELECT CASE WHEN ? THEN date(occurred_at,'unixepoch') END AS day,
                    provider, model, count(*) AS responses,
                    CASE WHEN count(input_tokens) = count(*) THEN sum(input_tokens) END AS input,
                    CASE WHEN count(cached_tokens) = count(*) THEN sum(cached_tokens) END AS cached,
                    CASE WHEN count(output_tokens) = count(*) THEN sum(output_tokens) END AS output
             FROM usage WHERE scope_id = ?
             GROUP BY day, provider, model ORDER BY day, provider, model",
        )
        .bind(daily)
        .bind(&self.scope)
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                let input_tokens: Option<i64> = row.try_get("input")?;
                let cached_tokens = row.try_get("cached")?;
                Ok(UsageStats {
                    day: row.try_get("day")?,
                    provider: row.try_get("provider")?,
                    model: row.try_get("model")?,
                    tokens: TokenStats {
                        responses: row.try_get("responses")?,
                        input_tokens,
                        cached_tokens,
                        uncached_tokens: input_tokens.zip(cached_tokens).map(|(i, c)| i - c),
                        output_tokens: row.try_get("output")?,
                    },
                })
            })
            .collect()
    }
}
