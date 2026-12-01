//! UI-independent application core for ProjectLauncher.
pub mod batch;
pub mod config;
pub mod logs;
pub mod ports;
pub mod runner;

pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;
