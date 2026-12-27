pub mod clock;
pub mod config;
pub mod crews;
pub mod handoff;
mod helper_threads;
pub mod hub;
pub mod mcp;
pub mod providers;
pub mod scheduler;
pub mod server;
mod shell;
pub mod store_thread;
#[expect(dead_code, reason = "Reviews wait for active test runs in PR 6")]
pub mod test_runs;
pub mod usage;
#[expect(
    dead_code,
    reason = "Reviews consume finished work and turn snapshots in PR 6"
)]
mod work_proof;
#[expect(
    dead_code,
    reason = "Reviews persist and reload snapshot trees in PR 6"
)]
pub mod worktrees;
