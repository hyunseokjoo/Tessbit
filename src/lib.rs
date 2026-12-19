//! Tessbit's local API. Commands and future dashboards share these types.
pub mod bit_policy;
mod bits;
mod metrics;
mod store;
mod tokens;

pub use bits::{
    Bit, ByteCounts, FilterEngine, Filtered, JsonBit, LogBit, Mode, OutputGuard, diff_summary,
    filter, filter_with_counter,
};
pub use metrics::{
    FilterStats, InputDetails, MeasurementStats, OptimizationStats, Report, ResponseUsage,
    TokenStats, Usage, UsageStats,
};
pub use store::Workspace;
pub use tokens::{
    Optimization, TOKENIZER, TOKENIZER_VERSION, Unmeasured, check_token_spans, count_tokens,
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
