//! Log setup: `RUST_LOG` when set, `info` otherwise.

/// Call once, before anything logs.
pub fn init() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
}
