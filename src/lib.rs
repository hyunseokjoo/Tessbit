mod bits;
mod metrics;
mod store;
mod tokens;

pub use bits::policy as bit_policy;
pub use bits::{
    Bit, ByteCounts, FilterEngine, Filtered, JsonBit, LogBit, MAX_INPUT, Mode, OutputGuard,
    diff_summary, filter, filter_with_counter, shorten_blocks,
};
pub use metrics::{
    FilterStats, InputDetails, MeasurementStats, OptimizationStats, Report, ResponseUsage,
    ScopeStats, TokenStats, Usage, UsageStats,
};
pub use store::{MAX_LABEL, REFERENCE_PLACEHOLDER, Workspace, restore_hint};
pub use tokens::{
    Optimization, TOKENIZER, TOKENIZER_VERSION, Unmeasured, check_token_spans,
    count_each_text_once, count_tokens,
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
