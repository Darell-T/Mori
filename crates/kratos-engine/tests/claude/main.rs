#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

#[path = "../common/mod.rs"]
mod common;
mod compacting;
mod context;
mod guards;
mod harness;
mod helpers;
mod lifecycle;
mod limit_failures;
mod own_turns;
mod perf;
mod permissions;
mod plans;
mod protected_reads;
mod release;
mod reliability;
mod reports;
mod requests;
mod rules;
mod runaway;
mod stop_hooks;
mod tools;
mod turns;
mod usage;
