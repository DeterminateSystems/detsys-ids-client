mod basic;
mod slow_transport;
mod spans;
mod timeout;

use once_cell::sync::Lazy;
use tracing_subscriber::{EnvFilter, fmt};

pub(crate) static TRACING: Lazy<()> = Lazy::new(|| {
    let _ = fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
});

pub(crate) fn init_tracing() {
    Lazy::force(&TRACING);
}
