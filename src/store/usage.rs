use super::Workspace;
use crate::{ResponseUsage, Result, TokenStats, UsageStats};
use sqlx_core::{connection::Connection, query::query, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::SqliteConnection;
use std::collections::BTreeMap;

impl Workspace {
    pub async fn import(&self, response: &ResponseUsage) -> Result<bool> {
        response.validate()?;
        let mut conn = self.existing().await?.ok_or("run tessbit init first")?;
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
        let duplicate: bool = query_scalar(
            "SELECT EXISTS(SELECT 1 FROM usage WHERE scope_id = ? AND response_id = ?)",
        )
        .bind(self.scope_id())
        .bind(&response.id)
        .fetch_one(&mut *tx)
        .await?;
        if duplicate {
            tx.commit().await?;
            return Ok(false);
        }
        // Check the all-days group as well as daily totals, even with unknown counters.
        let rows = query(
            "SELECT input_tokens, cached_tokens, output_tokens FROM usage
             WHERE scope_id = ? AND provider IS ? AND model IS ?",
        )
        .bind(self.scope_id())
        .bind(&response.provider)
        .bind(&response.model)
        .fetch_all(&mut *tx)
        .await?;
        for (column, value) in [
            ("input_tokens", response.usage.input_tokens),
            ("cached_tokens", response.cached()),
            ("output_tokens", response.usage.output_tokens),
        ] {
            if let Some(value) = value {
                let mut total = u128::try_from(value)?;
                for row in &rows {
                    total += u128::from(row.try_get::<Option<u64>, _>(column)?.unwrap_or(0));
                }
                if total > i64::MAX as u128 {
                    return Err(format!("usage counter total exceeds i64::MAX: {column}").into());
                }
            }
        }
        let result = query(
            "INSERT INTO usage(scope_id, response_id, occurred_at, provider, model,
                              input_tokens, cached_tokens, output_tokens)
             VALUES (?, ?, coalesce(?, CAST(strftime('%s','now') AS INTEGER)), ?, ?, ?, ?, ?)
             ON CONFLICT(scope_id, response_id) DO NOTHING",
        )
        .bind(self.scope_id())
        .bind(&response.id)
        .bind(response.created_at)
        .bind(&response.provider)
        .bind(&response.model)
        .bind(response.usage.input_tokens)
        .bind(response.cached())
        .bind(response.usage.output_tokens)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }

    pub(super) async fn usage(
        &self,
        conn: &mut SqliteConnection,
        daily: bool,
    ) -> Result<Vec<UsageStats>> {
        // Older databases may already exceed SQLite's signed 64-bit SUM range.
        let rows = query(
            "SELECT CASE WHEN ? THEN date(occurred_at,'unixepoch') END AS day,
                    provider, model, input_tokens, cached_tokens, output_tokens
             FROM usage WHERE scope_id = ?",
        )
        .bind(daily)
        .bind(self.scope_id())
        .fetch_all(conn)
        .await?;
        let mut groups = BTreeMap::new();
        for row in rows {
            let key: (Option<String>, Option<String>, Option<String>) = (
                row.try_get("day")?,
                row.try_get("provider")?,
                row.try_get("model")?,
            );
            let tokens = groups.entry(key).or_insert(TokenStats {
                responses: 0,
                input_tokens: Some(0),
                cached_tokens: Some(0),
                uncached_tokens: None,
                output_tokens: Some(0),
            });
            tokens.responses += 1;
            // A missing counter makes the entire group's counter unknown.
            for (total, column) in [
                (&mut tokens.input_tokens, "input_tokens"),
                (&mut tokens.cached_tokens, "cached_tokens"),
                (&mut tokens.output_tokens, "output_tokens"),
            ] {
                *total = total
                    .zip(row.try_get::<Option<u64>, _>(column)?)
                    .map(|(sum, value)| sum + u128::from(value));
            }
        }
        Ok(groups
            .into_iter()
            .map(|((day, provider, model), mut tokens)| {
                tokens.uncached_tokens = tokens
                    .input_tokens
                    .zip(tokens.cached_tokens)
                    .map(|(input, cached)| input - cached);
                UsageStats {
                    day,
                    provider,
                    model,
                    tokens,
                }
            })
            .collect())
    }
}
