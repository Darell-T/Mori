use kratos_protocol::{ChangedFileStatus, ChangesBaseline, Permission, ThreadChanges};

use super::test_runs::chat;

#[test]
fn a_chat_shows_what_its_turn_changed_and_none_of_what_was_already_there() {
    let chat = chat(Permission::AskMe);
    chat.write("README.md", "the user's\n");
    let shown = || chat.client.thread_changes(&chat.thread.id).unwrap();
    assert_eq!(
        shown(),
        ThreadChanges::none_since(ChangesBaseline::NoTurnYet)
    );

    chat.start_turn();
    chat.write("README.md", "the user's\nthe agent's\n");
    chat.finish_turn();
    super::running_engine::wait_for_turn(&chat.client, &chat.thread, false);
    let changes = shown();

    assert!(matches!(changes.baseline, ChangesBaseline::Tree { .. }));
    assert_eq!((changes.added(), changes.removed()), (1, 0));
    assert_eq!(changes.files.len(), 1, "{changes:?}");
    let file = &changes.files[0];
    assert_eq!(file.path, "README.md");
    assert_eq!(file.status, ChangedFileStatus::Modified);
    assert!(file.diff.contains("+the agent's"), "{}", file.diff);
    assert!(!file.shared && !changes.truncated);
}
