use super::Workspace;
use crate::{
    ByteCounts, FilterStats, Filtered, MeasurementStats, Mode, Optimization, OptimizationStats,
    Report, Result, ScopeStats, Unmeasured,
};
use sqlx_core::{connection::Connection, query::query, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};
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
            total: all_modes(),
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
        let mut totals = Totals::new();
        for row in &rows {
            totals.add(FilterCall::read(row)?)?;
        }
        totals.write_to(&mut report);
        report.usage = self.usage(&mut tx, daily, all).await?;
        tx.commit().await?;
        Ok(report)
    }
}

struct FilterCall {
    day: Option<String>,
    scope_id: String,
    project_id: Option<String>,
    mode: String,
    bytes: ByteCounts,
    measured: Option<Measured>,
}

struct Measured {
    tokenizer: String,
    version: String,
    tokens: Optimization,
}

impl FilterCall {
    fn read(row: &SqliteRow) -> Result<Self> {
        Ok(Self {
            day: row.try_get("day")?,
            scope_id: row.try_get("scope_id")?,
            project_id: row.try_get("project_id")?,
            mode: row.try_get("mode")?,
            bytes: ByteCounts {
                input_bytes: row.try_get("input_bytes")?,
                output_bytes: row.try_get("output_bytes")?,
            },
            measured: Measured::read(row)?,
        })
    }

    fn add_to(&self, stats: &mut FilterStats) -> Result<()> {
        stats.add(1, self.bytes)?;
        stats
            .tokens
            .add(self.measured.as_ref().map(|measured| measured.tokens));
        Ok(())
    }
}

impl Measured {
    fn read(row: &SqliteRow) -> Result<Option<Self>> {
        let input: Option<u64> = row.try_get("input_tokens")?;
        let output: Option<u64> = row.try_get("output_tokens")?;
        let Some((input_tokens, output_tokens)) = input.zip(output) else {
            return Ok(None);
        };
        Ok(Some(Self {
            tokenizer: row.try_get("tokenizer")?,
            version: row.try_get("tokenizer_version")?,
            tokens: Optimization {
                input_tokens,
                output_tokens,
            },
        }))
    }
}

struct Totals {
    total: FilterStats,
    filters: BTreeMap<(Option<String>, String), FilterStats>,
    measurements: BTreeMap<(Option<String>, String, String, String), OptimizationStats>,
    scopes: BTreeMap<String, ScopeStats>,
}

impl Totals {
    fn new() -> Self {
        Self {
            total: all_modes(),
            filters: BTreeMap::new(),
            measurements: BTreeMap::new(),
            scopes: BTreeMap::new(),
        }
    }

    fn add(&mut self, call: FilterCall) -> Result<()> {
        if let Some(measured) = &call.measured {
            self.measurements
                .entry((
                    call.day.clone(),
                    call.mode.clone(),
                    measured.tokenizer.clone(),
                    measured.version.clone(),
                ))
                .or_default()
                .add(Some(measured.tokens));
        }
        call.add_to(
            self.filters
                .entry((call.day.clone(), call.mode.clone()))
                .or_insert_with(|| FilterStats {
                    day: call.day.clone(),
                    mode: call.mode.clone(),
                    ..Default::default()
                }),
        )?;
        call.add_to(
            &mut self
                .scopes
                .entry(call.scope_id.clone())
                .or_insert_with(|| ScopeStats {
                    scope_id: call.scope_id.clone(),
                    project_id: call.project_id.clone(),
                    total: all_modes(),
                })
                .total,
        )?;
        call.add_to(&mut self.total)
    }

    fn write_to(self, report: &mut Report) {
        report.total = self.total;
        report.filters = self.filters.into_values().collect();
        if let Some(scopes) = &mut report.scopes {
            *scopes = self.scopes.into_values().collect();
        }
        report.measurements = self
            .measurements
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
    }
}

fn all_modes() -> FilterStats {
    FilterStats {
        mode: "all".into(),
        ..Default::default()
    }
}
