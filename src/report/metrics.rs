use crate::{ByteCounts, Optimization, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize)]
pub struct FilterStats {
    pub day: Option<String>,
    pub mode: String,
    pub calls: u64,
    #[serde(flatten)]
    pub bytes: ByteCounts,
    pub saved_bytes: u64,
    pub savings_percent: f64,
    pub tokens: OptimizationStats,
}

impl FilterStats {
    pub(crate) fn add(&mut self, calls: u64, bytes: ByteCounts) -> Result<()> {
        let input = u128::from(self.bytes.input_bytes) + u128::from(bytes.input_bytes);
        let output = u128::from(self.bytes.output_bytes) + u128::from(bytes.output_bytes);
        let input_bytes =
            u64::try_from(input).map_err(|_| "filter input byte total exceeds u64::MAX")?;
        let output_bytes =
            u64::try_from(output).map_err(|_| "filter output byte total exceeds u64::MAX")?;
        self.calls += calls;
        self.bytes = ByteCounts {
            input_bytes,
            output_bytes,
        };
        self.saved_bytes = self.bytes.input_bytes - self.bytes.output_bytes;
        self.savings_percent =
            100.0 * self.saved_bytes as f64 / self.bytes.input_bytes.max(1) as f64;
        Ok(())
    }
}

#[derive(Debug, Default, Serialize)]
pub struct OptimizationStats {
    pub measured_calls: u64,
    pub unmeasured_calls: u64,
    pub input_tokens: Option<u128>,
    pub output_tokens: Option<u128>,
    pub saved_tokens: Option<i128>,
    pub savings_percent: Option<f64>,
}

impl OptimizationStats {
    pub(crate) fn add(&mut self, measurement: Option<Optimization>) {
        let Some(measurement) = measurement else {
            self.unmeasured_calls += 1;
            return;
        };
        self.measured_calls += 1;
        let input = self.input_tokens.unwrap_or(0) + u128::from(measurement.input_tokens);
        let output = self.output_tokens.unwrap_or(0) + u128::from(measurement.output_tokens);
        let saved = self.saved_tokens.unwrap_or(0) + measurement.saved_tokens();
        self.input_tokens = Some(input);
        self.output_tokens = Some(output);
        self.saved_tokens = Some(saved);
        self.savings_percent = Some(if input == 0 {
            0.0
        } else {
            100.0 * saved as f64 / input as f64
        });
    }
}

#[derive(Debug, Serialize)]
pub struct MeasurementStats {
    pub day: Option<String>,
    pub mode: String,
    pub tokenizer: String,
    pub tokenizer_version: String,
    #[serde(flatten)]
    pub tokens: OptimizationStats,
}

#[derive(Debug, Deserialize)]
pub struct ResponseUsage {
    pub id: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub created_at: Option<i64>,
    pub usage: Usage,
}

#[derive(Debug, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<i64>,
    pub input_tokens_details: Option<InputDetails>,
    pub output_tokens: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct InputDetails {
    pub cached_tokens: Option<i64>,
}

impl ResponseUsage {
    pub(crate) fn cached(&self) -> Option<i64> {
        self.usage.input_tokens_details.as_ref()?.cached_tokens
    }

    pub(crate) fn validate(&self) -> Result<()> {
        for value in [Some(&self.id), self.provider.as_ref(), self.model.as_ref()]
            .into_iter()
            .flatten()
        {
            if value.trim().is_empty() || value.len() > 256 || value.contains(char::is_control) {
                return Err("invalid response id, provider or model".into());
            }
        }
        let input = self.usage.input_tokens;
        let cached = self.cached();
        let output = self.usage.output_tokens;
        if [input, cached, output].iter().all(Option::is_none)
            || [input, cached, output].into_iter().flatten().any(|n| n < 0)
            || matches!((input,cached), (Some(i),Some(c)) if c > i)
            || self
                .created_at
                .is_some_and(|t| !(0..=253402300799).contains(&t))
        {
            return Err("invalid usage counters or created_at".into());
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct TokenStats {
    pub responses: u64,
    pub input_tokens: Option<u128>,
    pub cached_tokens: Option<u128>,
    pub uncached_tokens: Option<u128>,
    pub output_tokens: Option<u128>,
}

#[derive(Debug, Serialize)]
pub struct UsageStats {
    pub day: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(flatten)]
    pub tokens: TokenStats,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub scope_id: String,
    pub daily: bool,
    pub total: FilterStats,
    pub filters: Vec<FilterStats>,
    pub measurements: Vec<MeasurementStats>,
    pub usage: Vec<UsageStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<ScopeStats>>,
}

#[derive(Debug, Serialize)]
pub struct ScopeStats {
    pub scope_id: String,
    pub project_id: Option<String>,
    #[serde(flatten)]
    pub total: FilterStats,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weighted_savings() {
        let mut stats = FilterStats::default();
        stats.add(1, ByteCounts::default()).unwrap();
        assert_eq!(stats.savings_percent, 0.0);
        stats
            .add(
                1,
                ByteCounts {
                    input_bytes: 10,
                    output_bytes: 5,
                },
            )
            .unwrap();
        stats
            .add(
                1,
                ByteCounts {
                    input_bytes: 90,
                    output_bytes: 90,
                },
            )
            .unwrap();
        assert_eq!(stats.savings_percent, 5.0);
    }

    #[test]
    fn unknown_cache_is_distinct_from_zero() {
        let mut response: ResponseUsage =
            serde_json::from_str(r#"{"id":"r","usage":{"input_tokens":1}}"#).unwrap();
        response.validate().unwrap();
        assert_eq!(response.cached(), None);
        response.usage.input_tokens_details = Some(InputDetails {
            cached_tokens: Some(2),
        });
        assert!(response.validate().is_err());
    }
}
