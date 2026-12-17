use super::Workspace;
use crate::{ByteCounts, FilterStats, Mode, Report, Result};
use sqlx_core::{connection::Connection, query::query, row::Row};

impl Workspace {
    pub async fn record(&self, mode: Mode, bytes: ByteCounts) -> Result<()> {
        let Some(mut conn) = self.existing().await? else {
            return Ok(());
        };
        query(
            "INSERT INTO filter_event(scope_id, mode, input_bytes, output_bytes)
             VALUES (?, ?, ?, ?)",
        )
        .bind(&self.scope)
        .bind(mode.name())
        .bind(i64::try_from(bytes.input_bytes)?)
        .bind(i64::try_from(bytes.output_bytes)?)
        .execute(&mut conn)
        .await?;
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
