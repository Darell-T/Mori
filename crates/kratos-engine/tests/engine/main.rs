#![expect(
    clippy::unreachable,
    reason = "test code may stop with unreachable! on a variant it already ruled out"
)]

mod advisor;
mod agents;
mod archive;
mod caller_errors;
mod chat_changes;
mod claude_threads;
mod codex_process;
mod continuations;
mod data_directory;
mod event_stream;
mod finished_work;
mod handoff;
mod helper_threads;
mod mcp;
mod reviews;
mod running_engine;
mod server;
mod side_chats;
mod startup;
mod test_runs;
mod thread_places;
