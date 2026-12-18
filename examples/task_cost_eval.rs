//! Offline, development-only comparison of explicitly paired task runs.
//! See task_cost_eval.md for the JSONL schema and synthetic example.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, BufRead, BufReader},
    path::Path,
    process::ExitCode,
};

#[derive(Debug, Deserialize)]
#[serde(transparent, bound(deserialize = "T: Deserialize<'de>"))]
struct Object<T>(#[serde(deserialize_with = "deserialize_object")] T);

fn deserialize_object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ObjectVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(
                formatter,
                "a JSON object for {}",
                std::any::type_name::<T>()
            )
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
}

fn deserialize_billing<'de, D>(deserializer: D) -> Result<Option<Billing>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<Object<Billing>>::deserialize(deserializer)
        .map(|billing| billing.map(|Object(bill)| bill))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    task_id: String,
    model: String,
    environment: String,
    repetition: u64,
    success: bool,
    original_requeries: u64,
    #[serde(deserialize_with = "deserialize_object")]
    provider_usage: Usage,
    #[serde(deserialize_with = "deserialize_object")]
    filter_tokens: FilterTokens,
    #[serde(default, deserialize_with = "deserialize_billing")]
    billing: Option<Billing>,
}

impl Run {
    fn key(&self) -> (&str, &str, &str, u64) {
        (
            &self.task_id,
            &self.model,
            &self.environment,
            self.repetition,
        )
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FilterTokens {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Billing {
    currency: String,
    amount_micros: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum CostPerSuccess {
    Measured { amount_micros: f64 },
    Unmeasured { reason: &'static str },
}

#[derive(Debug, Serialize)]
struct Summary {
    tasks: usize,
    successes: usize,
    success_rate: f64,
    original_requeries: u64,
    provider_usage: Usage,
    provider_non_cached_input_tokens: Option<u64>,
    filter_tokens: FilterTokens,
    total_billed_micros: Option<u64>,
    cost_per_success: CostPerSuccess,
}

#[derive(Debug, Serialize)]
struct Report {
    schema_version: u8,
    currency: Option<String>,
    baseline: Summary,
    experiment: Summary,
}

fn read_runs(path: &Path) -> Result<Vec<Run>, String> {
    let file = File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut runs = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let location = format!("{}:{}", path.display(), index + 1);
        let line = line.map_err(|error| format!("{location}: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let Object(run) =
            serde_json::from_str(&line).map_err(|error| format!("{location}: {error}"))?;
        runs.push(run);
    }
    Ok(runs)
}

fn sum_known(runs: &[Run], value: impl Fn(&Run) -> Option<u64>) -> Result<Option<u64>, String> {
    let Some(values) = runs.iter().map(value).collect::<Option<Vec<_>>>() else {
        return Ok(None);
    };
    values
        .into_iter()
        .try_fold(0_u64, |total, value| {
            total
                .checked_add(value)
                .ok_or_else(|| "total exceeds u64".to_owned())
        })
        .map(Some)
}

fn summarize(runs: &[Run]) -> Result<Summary, String> {
    let successes = runs.iter().filter(|run| run.success).count();
    let input_tokens = sum_known(runs, |run| run.provider_usage.input_tokens)?;
    let cached_input_tokens = sum_known(runs, |run| run.provider_usage.cached_input_tokens)?;
    let total_billed_micros = sum_known(runs, |run| {
        run.billing.as_ref().and_then(|bill| bill.amount_micros)
    })?;
    let cost_per_success = match (total_billed_micros, successes) {
        (None, _) => CostPerSuccess::Unmeasured {
            reason: "missing_billing",
        },
        (_, 0) => CostPerSuccess::Unmeasured {
            reason: "no_successes",
        },
        (Some(total), _) => CostPerSuccess::Measured {
            amount_micros: total as f64 / successes as f64,
        },
    };
    Ok(Summary {
        tasks: runs.len(),
        successes,
        success_rate: successes as f64 / runs.len() as f64,
        original_requeries: sum_known(runs, |run| Some(run.original_requeries))?.unwrap(),
        provider_non_cached_input_tokens: input_tokens
            .zip(cached_input_tokens)
            .map(|(input, cache)| input - cache),
        provider_usage: Usage {
            input_tokens,
            cached_input_tokens,
            output_tokens: sum_known(runs, |run| run.provider_usage.output_tokens)?,
        },
        filter_tokens: FilterTokens {
            input_tokens: sum_known(runs, |run| run.filter_tokens.input_tokens)?,
            output_tokens: sum_known(runs, |run| run.filter_tokens.output_tokens)?,
        },
        total_billed_micros,
        cost_per_success,
    })
}

fn compare(baseline: &[Run], experiment: &[Run]) -> Result<Report, String> {
    let mut keys = Vec::new();
    let mut currencies = BTreeSet::new();
    for (condition, runs) in [("baseline", baseline), ("experiment", experiment)] {
        if runs.is_empty() {
            return Err(format!("{condition}: no task runs"));
        }
        let mut condition_keys = BTreeSet::new();
        for run in runs {
            let key = run.key();
            if [key.0, key.1, key.2]
                .iter()
                .any(|value| value.trim().is_empty())
            {
                return Err(format!(
                    "{condition}: empty task_id, model or environment: {key:?}"
                ));
            }
            if !condition_keys.insert(key) {
                return Err(format!("{condition}: duplicate task identity: {key:?}"));
            }
            if let (Some(input), Some(cache)) = (
                run.provider_usage.input_tokens,
                run.provider_usage.cached_input_tokens,
            ) && cache > input
            {
                return Err(format!(
                    "{condition}: cached input exceeds provider input: {key:?}"
                ));
            }
            if let Some(bill) = &run.billing {
                if bill.currency.len() != 3
                    || !bill.currency.bytes().all(|byte| byte.is_ascii_uppercase())
                {
                    return Err(format!(
                        "{condition}: currency must be a three-letter uppercase code: {key:?}"
                    ));
                }
                currencies.insert(bill.currency.as_str());
            }
        }
        keys.push(condition_keys);
    }
    if keys[0] != keys[1] {
        let baseline_only: Vec<_> = keys[0].difference(&keys[1]).collect();
        let experiment_only: Vec<_> = keys[1].difference(&keys[0]).collect();
        return Err(format!(
            "unmatched task pairs; baseline only: {baseline_only:?}; experiment only: {experiment_only:?}"
        ));
    }
    if currencies.len() > 1 {
        return Err(format!("mixed currencies: {currencies:?}"));
    }
    Ok(Report {
        schema_version: 1,
        currency: currencies.first().map(|currency| (*currency).to_owned()),
        baseline: summarize(baseline)?,
        experiment: summarize(experiment)?,
    })
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [baseline, experiment] = args.as_slice() else {
        eprintln!("usage: task_cost_eval BASELINE.jsonl EXPERIMENT.jsonl");
        return ExitCode::from(2);
    };
    let result = (|| {
        let report = compare(
            &read_runs(Path::new(baseline))?,
            &read_runs(Path::new(experiment))?,
        )?;
        serde_json::to_writer_pretty(io::stdout().lock(), &report)
            .map_err(|error| error.to_string())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("task_cost_eval: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn row() -> Value {
        json!({
            "task_id": "synthetic-task", "model": "synthetic-model", "environment": "offline", "repetition": 1,
            "success": true, "original_requeries": 1,
            "provider_usage": {"input_tokens": 100, "cached_input_tokens": 60, "output_tokens": 20},
            "filter_tokens": {"input_tokens": 900, "output_tokens": 300},
            "billing": {"currency": "USD", "amount_micros": 2_000_000}
        })
    }

    fn runs(values: &[Value]) -> Vec<Run> {
        values
            .iter()
            .cloned()
            .map(|value| serde_json::from_value(value).unwrap())
            .collect()
    }

    fn report(values: &[Value]) -> Value {
        serde_json::to_value(compare(&runs(values), &runs(values)).unwrap()).unwrap()
    }

    #[test]
    fn positional_arrays_are_rejected_at_every_object_boundary() {
        for (field, array) in [
            (
                None,
                json!([
                    "synthetic-task", "synthetic-model", "offline", 1, true, 1,
                    {"input_tokens": 100, "cached_input_tokens": 60, "output_tokens": 20},
                    {"input_tokens": 900, "output_tokens": 300},
                    {"currency": "USD", "amount_micros": 2_000_000}
                ]),
            ),
            (Some("provider_usage"), json!([100, 60, 20])),
            (Some("filter_tokens"), json!([900, 300])),
            (Some("billing"), json!(["USD", 9_000_000])),
        ] {
            let mut value = row();
            if let Some(field) = field {
                value[field] = array;
            } else {
                value = array;
            }
            let error = serde_json::from_value::<Object<Run>>(value).unwrap_err();
            assert!(
                error.to_string().contains("JSON object"),
                "{field:?}: {error}"
            );
        }
    }

    #[test]
    fn provider_cache_is_a_subset_and_filter_tokens_are_separate() {
        let result = report(&[row()]);
        assert_eq!(result["baseline"]["provider_usage"]["input_tokens"], 100);
        assert_eq!(
            result["baseline"]["provider_usage"]["cached_input_tokens"],
            60
        );
        assert_eq!(result["baseline"]["provider_non_cached_input_tokens"], 40);
        assert_eq!(result["baseline"]["filter_tokens"]["input_tokens"], 900);
    }

    #[test]
    fn zero_successes_and_any_missing_bill_are_unmeasured() {
        let mut failed = row();
        failed["success"] = json!(false);
        let result = report(&[failed]);
        assert_eq!(result["baseline"]["total_billed_micros"], 2_000_000);
        assert_eq!(
            result["baseline"]["cost_per_success"]["status"],
            "unmeasured"
        );
        assert_eq!(
            result["baseline"]["cost_per_success"]["reason"],
            "no_successes"
        );
        for missing in [false, true] {
            let mut unknown = row();
            unknown["task_id"] = json!("unknown-bill");
            unknown["success"] = json!(false);
            if missing {
                unknown.as_object_mut().unwrap().remove("billing");
            } else {
                unknown["billing"] = Value::Null;
            }
            let result = report(&[row(), unknown]);
            assert!(result["baseline"]["total_billed_micros"].is_null());
            assert_eq!(
                result["baseline"]["cost_per_success"]["reason"],
                "missing_billing"
            );
            assert!(
                result["baseline"]["cost_per_success"]
                    .get("amount_micros")
                    .is_none()
            );
        }
        let mut missing_amount = row();
        missing_amount["billing"]
            .as_object_mut()
            .unwrap()
            .remove("amount_micros");
        assert_eq!(
            report(&[missing_amount])["baseline"]["cost_per_success"]["reason"],
            "missing_billing"
        );
        let mut unknown = row();
        unknown["task_id"] = json!("unknown");
        unknown["billing"] = Value::Null;
        let mut large = row();
        large["task_id"] = json!("large");
        large["billing"]["amount_micros"] = json!(u64::MAX);
        for values in [
            vec![row(), large.clone(), unknown.clone()],
            vec![unknown, large, row()],
        ] {
            assert_eq!(
                report(&values)["baseline"]["cost_per_success"]["reason"],
                "missing_billing"
            );
        }
    }

    #[test]
    fn missing_usage_stays_unknown_and_explicit_zero_is_measured() {
        let mut value = row();
        value["provider_usage"]["cached_input_tokens"] = Value::Null;
        let result = report(&[row(), {
            let mut second = value.clone();
            second["repetition"] = json!(2);
            second
        }]);
        assert_eq!(result["baseline"]["provider_usage"]["input_tokens"], 200);
        assert!(result["baseline"]["provider_usage"]["cached_input_tokens"].is_null());
        assert!(result["baseline"]["provider_non_cached_input_tokens"].is_null());
        value["billing"]["amount_micros"] = json!(0);
        value["provider_usage"]["cached_input_tokens"] = json!(0);
        let result = report(&[value]);
        assert_eq!(result["baseline"]["provider_non_cached_input_tokens"], 100);
        assert_eq!(result["baseline"]["cost_per_success"]["amount_micros"], 0.0);
    }

    #[test]
    fn all_four_pair_fields_must_match_and_duplicates_are_rejected() {
        for field in ["task_id", "model", "environment", "repetition"] {
            let mut other = row();
            other[field] = if field == "repetition" {
                json!(2)
            } else {
                json!("different")
            };
            let error = compare(&runs(&[row()]), &runs(&[other])).unwrap_err();
            assert!(error.contains("unmatched task pairs"), "{error}");
        }
        for baseline_duplicate in [true, false] {
            let single = runs(&[row()]);
            let duplicate = runs(&[row(), row()]);
            let error = if baseline_duplicate {
                compare(&duplicate, &single)
            } else {
                compare(&single, &duplicate)
            }
            .unwrap_err();
            assert!(error.contains("duplicate task identity"), "{error}");
        }
        let mut repeated = row();
        repeated["repetition"] = json!(2);
        assert_eq!(report(&[row(), repeated])["baseline"]["tasks"], 2);
    }

    #[test]
    fn mixed_currencies_across_or_within_conditions_are_rejected() {
        let mut euro = row();
        euro["billing"]["currency"] = json!("EUR");
        let error = compare(&runs(&[row()]), &runs(&[euro.clone()])).unwrap_err();
        assert!(error.contains("mixed currencies"), "{error}");
        euro["task_id"] = json!("second");
        let values = runs(&[row(), euro]);
        assert!(
            compare(&values, &values)
                .unwrap_err()
                .contains("mixed currencies")
        );
    }

    #[test]
    fn invalid_types_cache_values_empty_inputs_and_overflow_are_rejected() {
        assert!(compare(&[], &[]).unwrap_err().contains("no task runs"));
        for (field, value) in [
            ("success", json!("true")),
            ("repetition", json!(-1)),
            ("unexpected", json!(0)),
        ] {
            let mut invalid = row();
            invalid[field] = value;
            assert!(serde_json::from_value::<Run>(invalid).is_err());
        }
        let mut invalid = row();
        invalid["provider_usage"]["cached_input_tokens"] = json!(101);
        let values = runs(&[invalid]);
        assert!(
            compare(&values, &values)
                .unwrap_err()
                .contains("cached input exceeds")
        );
        let mut large = row();
        large["task_id"] = json!("large");
        large["billing"]["amount_micros"] = json!(u64::MAX);
        let values = runs(&[row(), large]);
        assert!(
            compare(&values, &values)
                .unwrap_err()
                .contains("total exceeds u64")
        );
    }
}
