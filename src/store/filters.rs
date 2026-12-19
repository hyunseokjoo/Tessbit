use super::Workspace;
use crate::{
    ByteCounts, FilterStats, Filtered, MeasurementStats, Mode, Optimization, OptimizationStats,
    Report, Result, ScopeStats, Unmeasured,
};
use sqlx_core::{connection::Connection, query::query, row::Row};
use sqlx_sqlite::SqliteConnection;
use std::{collections::BTreeMap, time::Duration};

impl Workspace {
    pub async fn record(&self, mode: Mode, filtered: Filtered) -> Result<()> {
        self.record_as(mode.name(), filtered).await
    }

    pub async fn record_as(&self, name: &str, filtered: Filtered) -> Result<()> {
        match self.existing().await? {
            Some(conn) => self.insert(conn, name, filtered).await,
            None => Ok(()),
        }
    }

    pub async fn record_reduction(&self, mode: Mode, filtered: Filtered) -> Result<()> {
        if filtered.bytes.output_bytes >= filtered.bytes.input_bytes {
            return Ok(());
        }
        match self.statistics().await? {
            Some(conn) => self.insert(conn, mode.name(), filtered).await,
            None => Ok(()),
        }
    }

    async fn insert(
        &self,
        mut conn: SqliteConnection,
        name: &str,
        filtered: Filtered,
    ) -> Result<()> {
        query("PRAGMA busy_timeout = 250")
            .execute(&mut conn)
            .await?;
        let (input_tokens, output_tokens, unmeasured) = match (filtered.tokens, filtered.tokenizer)
        {
            (Ok(tokens), Some(_)) => (
                Some(i64::try_from(tokens.input_tokens)?),
                Some(i64::try_from(tokens.output_tokens)?),
                None,
            ),
            (Ok(_), None) => (None, None, Some("custom_counter")),
            (Err(reason), _) => (
                None,
                None,
                Some(match reason {
                    Unmeasured::StreamingPass => "streaming_pass",
                    Unmeasured::InputTooLarge => "input_too_large",
                    Unmeasured::InvalidUtf8 => "invalid_utf8",
                    Unmeasured::TokenSpanTooLong => "token_span_too_long",
                    Unmeasured::PreTokenizationFailed(_) => "pre_tokenization_failed",
                    Unmeasured::TokenizerUnavailable(_) => "tokenizer_unavailable",
                }),
            ),
        };
        let mut tx = conn.begin().await?;
        let call = query(
            "INSERT INTO filter_event(scope_id, mode, input_bytes, output_bytes)
             VALUES (?, ?, ?, ?)",
        )
        .bind(self.scope_id())
        .bind(name)
        .bind(i64::try_from(filtered.bytes.input_bytes)?)
        .bind(i64::try_from(filtered.bytes.output_bytes)?)
        .execute(&mut *tx)
        .await?;
        if call.rows_affected() != 1 {
            return Err("filter event was not inserted".into());
        }
        let measurement = query(
            "INSERT INTO token_measurement(scope_id, call_id, tokenizer, tokenizer_version,
                                           input_tokens, output_tokens, unmeasured)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(self.scope_id())
        .bind(call.last_insert_rowid())
        .bind(filtered.tokenizer.map(|(name, _)| name))
        .bind(filtered.tokenizer.map(|(_, version)| version))
        .bind(input_tokens)
        .bind(output_tokens)
        .bind(unmeasured)
        .execute(&mut *tx)
        .await?;
        if measurement.rows_affected() != 1 {
            return Err("token measurement was not inserted".into());
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn stats(&self, daily: bool, all: bool) -> Result<Report> {
        let mut report = Report {
            schema_version: 1,
            scope_id: self.scope_id().to_owned(),
            daily,
            total: FilterStats {
                mode: "all".into(),
                ..Default::default()
            },
            filters: Vec::new(),
            measurements: Vec::new(),
            usage: Vec::new(),
            scopes: all.then(Vec::new),
        };
        let Some(mut conn) = self.database(Duration::from_secs(5)).await? else {
            return Ok(report);
        };
        let mut tx = conn.begin().await?;
        let rows = query(
            "SELECT CASE WHEN ? THEN date(f.occurred_at,'unixepoch') END AS day,
                    f.scope_id, p.project_id, f.mode, f.input_bytes, f.output_bytes,
                    m.tokenizer, m.tokenizer_version, m.input_tokens, m.output_tokens
             FROM filter_event f LEFT JOIN token_measurement m
               ON m.scope_id = f.scope_id AND m.call_id = f.id
             LEFT JOIN scope_project p ON p.scope_id = f.scope_id
             WHERE ? OR f.scope_id = ? OR p.project_id = ?",
        )
        .bind(daily)
        .bind(all)
        .bind(self.scope_id())
        .bind(self.verified_project())
        .fetch_all(&mut *tx)
        .await?;
        let mut filters = BTreeMap::new();
        let mut measurements = BTreeMap::new();
        let mut scopes = BTreeMap::new();
        for row in rows {
            let day: Option<String> = row.try_get("day")?;
            let scope_id: String = row.try_get("scope_id")?;
            let project_id: Option<String> = row.try_get("project_id")?;
            let mode: String = row.try_get("mode")?;
            let bytes = ByteCounts {
                input_bytes: row.try_get("input_bytes")?,
                output_bytes: row.try_get("output_bytes")?,
            };
            let measurement = row
                .try_get::<Option<u64>, _>("input_tokens")?
                .zip(row.try_get::<Option<u64>, _>("output_tokens")?)
                .map(|(input_tokens, output_tokens)| Optimization {
                    input_tokens,
                    output_tokens,
                });
            if let Some(measurement) = measurement {
                let tokenizer: String = row.try_get("tokenizer")?;
                let version: String = row.try_get("tokenizer_version")?;
                measurements
                    .entry((day.clone(), mode.clone(), tokenizer, version))
                    .or_insert_with(OptimizationStats::default)
                    .add(Some(measurement));
            }
            let group = filters
                .entry((day.clone(), mode.clone()))
                .or_insert_with(|| FilterStats {
                    day,
                    mode,
                    ..Default::default()
                });
            group.add(1, bytes)?;
            group.tokens.add(measurement);
            let scope = scopes
                .entry(scope_id.clone())
                .or_insert_with(|| ScopeStats {
                    scope_id,
                    project_id,
                    total: FilterStats {
                        mode: "all".into(),
                        ..Default::default()
                    },
                });
            scope.total.add(1, bytes)?;
            scope.total.tokens.add(measurement);
            report.total.add(1, bytes)?;
            report.total.tokens.add(measurement);
        }
        report.filters = filters.into_values().collect();
        if all {
            report.scopes = Some(scopes.into_values().collect());
        }
        report.measurements = measurements
            .into_iter()
            .map(
                |((day, mode, tokenizer, tokenizer_version), tokens)| MeasurementStats {
                    day,
                    mode,
                    tokenizer,
                    tokenizer_version,
                    tokens,
                },
            )
            .collect();
        report.usage = self.usage(&mut tx, daily, all).await?;
        tx.commit().await?;
        Ok(report)
    }
}
