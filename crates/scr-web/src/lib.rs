//! Bounded HTTP hosting with persistent, supervised interpreter processes.
#![forbid(unsafe_code)]
mod control;
mod dev;
pub use control::{ExecutionControlHost, ExecutionControlLease, MAX_EXECUTION_CONTROL_BYTES};
mod health;
mod observe;
mod proxy;
mod response;
mod server;
mod uploads;
mod worker;
pub use observe::LogFormat;
pub use server::{Config, serve};
pub use uploads::UploadConfig;
pub use worker::{run_worker, run_worker_with_control, run_worker_with_startup};
/// Opaque trusted-host startup metadata is separate from script source and requests.
pub const MAX_WORKER_STARTUP_BYTES: usize = 1024 * 1024;
