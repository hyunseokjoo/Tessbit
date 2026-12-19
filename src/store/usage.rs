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
            "SELECT EXISTS(SELECT 1 FROM usage u LEFT JOIN scope_project p ON p.scope_id = u.scope_id
             WHERE u.response_id = ? AND (u.scope_id = ? OR p.project_id = ?))",
        )
        .bind(&response.id)
        .bind(self.scope_id())
        .bind(self.verified_project())
        .fetch_one(&mut *tx)
        .await?;
        if duplicate {
            tx.commit().await?;
            return Ok(false);
        }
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
        all: bool,
    ) -> Result<Vec<UsageStats>> {
        let rows = query(
            "SELECT CASE WHEN ? THEN date(u.occurred_at,'unixepoch') END AS day,
                    u.provider, u.model, u.input_tokens, u.cached_tokens, u.output_tokens
             FROM usage u LEFT JOIN scope_project p ON p.scope_id = u.scope_id
             WHERE ? OR u.scope_id = ? OR p.project_id = ?",
        )
        .bind(daily)
        .bind(all)
        .bind(self.scope_id())
        .bind(self.verified_project())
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
