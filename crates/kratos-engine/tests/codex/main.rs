#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

mod approvals;
mod commands;
#[path = "../common/mod.rs"]
mod common;
mod compacting;
mod events;
mod guards;
mod harness;
mod helpers;
mod hooks;
mod plans;
mod queue;
mod ready;
mod recovery;
mod reply_questions;
mod runaway;
#[cfg(windows)]
mod sandbox;
mod settings;
mod usage;
mod work;
