//! Process-wide logging setup.
//!
//! Logging is configured once from `RUST_LOG` (falling back to a sane default)
//! so both this crate's events and the HTTP request traces from `tower-http`
//! reach the same subscriber.

use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

/// Default filter used when `RUST_LOG` is not set: our own events and one line
/// per request, with anything else at `warn` and above.
const DEFAULT_FILTER: &str = "warn,food_db=debug,tower_http=debug";

/// Installs the global subscriber. Calling it more than once is harmless: later
/// calls are ignored because the subscriber is already set.
pub fn init() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_target(true))
        .try_init();
}
