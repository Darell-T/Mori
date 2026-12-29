-- Never edit this file: databases in the field have already run it.
  CREATE TABLE helper_models_next (
    kind TEXT NOT NULL PRIMARY KEY CHECK (kind IN ('reader', 'builder', 'reviewer')),
    choice TEXT NOT NULL CHECK (json_valid(choice))
  ) WITHOUT ROWID;
  INSERT INTO helper_models_next SELECT kind, choice FROM helper_models;
  DROP TABLE helper_models;
  ALTER TABLE helper_models_next RENAME TO helper_models;
  CREATE TABLE helper_threads_next (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    parent_id TEXT NOT NULL REFERENCES threads (id),
    kind TEXT NOT NULL CHECK (kind IN ('reader', 'builder', 'reviewer')),
    CHECK (thread_id <> parent_id)
  ) WITHOUT ROWID;
  INSERT INTO helper_threads_next SELECT thread_id, parent_id, kind FROM helper_threads;
  DROP TABLE helper_threads;
  ALTER TABLE helper_threads_next RENAME TO helper_threads;
  CREATE INDEX helper_threads_by_parent ON helper_threads (parent_id);
  CREATE TABLE review_settings (
    only_row INTEGER NOT NULL PRIMARY KEY CHECK (only_row = 1),
    settings TEXT NOT NULL CHECK (json_valid(settings))
  );
  CREATE TABLE project_review_files (
    workspace_id TEXT NOT NULL PRIMARY KEY REFERENCES workspaces (id),
    file TEXT NOT NULL CHECK (file <> '')
  ) WITHOUT ROWID;
  CREATE TABLE chat_review_choices (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    choice TEXT NOT NULL CHECK (choice IN ('on', 'skipNext', 'off'))
  ) WITHOUT ROWID;
  CREATE TABLE tasks_to_review (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    asked_after INTEGER NOT NULL,
    last_turn TEXT NOT NULL,
    turn_reviewed_or_skipped TEXT,
    tree_before TEXT
  ) WITHOUT ROWID;
