//! Tessbit's local API. Commands and future dashboards share these types.
mod bits;
mod metrics;
mod store;
mod tokens;

pub use bits::{ByteCounts, Mode, filter};
pub use metrics::{
    FilterStats, InputDetails, Report, ResponseUsage, TokenStats, Usage, UsageStats,
};
pub use store::Workspace;
pub use tokens::{TOKENIZER, TOKENIZER_VERSION, Unmeasured, count_tokens};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
