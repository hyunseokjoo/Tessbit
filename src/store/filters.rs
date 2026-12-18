use super::Workspace;
use crate::{ByteCounts, FilterStats, Filtered, Mode, Report, Result, Unmeasured};
use sqlx_core::{connection::Connection, query::query, row::Row};

impl Workspace {
    pub async fn record(&self, mode: Mode, filtered: Filtered) -> Result<()> {
        let Some(mut conn) = self.existing().await? else {
            return Ok(());
        };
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
        .bind(&self.scope)
        .bind(mode.name())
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
        .bind(&self.scope)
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

    pub async fn stats(&self, daily: bool) -> Result<Report> {
        let mut report = Report {
            schema_version: 1,
            scope_id: self.scope.clone(),
            daily,
            total: FilterStats {
                mode: "all".into(),
                ..Default::default()
            },
            filters: Vec::new(),
            usage: Vec::new(),
        };
        let Some(mut conn) = self.existing().await? else {
            return Ok(report);
        };
        let mut tx = conn.begin().await?;
        let rows = query(
            "SELECT CASE WHEN ? THEN date(occurred_at,'unixepoch') END AS day,
                    mode, count(*) AS calls, sum(input_bytes) AS input, sum(output_bytes) AS output
             FROM filter_event WHERE scope_id = ?
             GROUP BY day, mode ORDER BY day, mode",
        )
        .bind(daily)
        .bind(&self.scope)
        .fetch_all(&mut *tx)
        .await?;
        for row in rows {
            let calls = row.try_get("calls")?;
            let bytes = ByteCounts {
                input_bytes: row.try_get("input")?,
                output_bytes: row.try_get("output")?,
            };
            let mut group = FilterStats {
                day: row.try_get("day")?,
                mode: row.try_get("mode")?,
                ..Default::default()
            };
            group.add(calls, bytes);
            report.total.add(calls, bytes);
            report.filters.push(group);
        }
        report.usage = self.usage(&mut tx, daily).await?;
        tx.commit().await?;
        Ok(report)
    }
}
