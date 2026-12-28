-- Never edit this file: databases in the field have already run it.
-- Version 22 remembers what each chat changed. `chat_baselines` keeps the git tree of a chat's
-- folder from before its first turn and from before its latest one, or no tree when git could not
-- copy the folder. `chat_files` names each file a chat touched by its full path, with the tree that
-- holds the file as it was before the chat first touched it.
  CREATE TABLE chat_baselines (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    first_tree TEXT,
    latest_tree TEXT,
    latest_at TEXT NOT NULL,
    CHECK ((first_tree IS NULL) = (latest_tree IS NULL))
  ) WITHOUT ROWID;
  CREATE TABLE chat_files (
    thread_id TEXT NOT NULL REFERENCES threads (id),
    file TEXT NOT NULL CHECK (file <> ''),
    before_tree TEXT NOT NULL,
    before_at TEXT NOT NULL,
    touched_at TEXT NOT NULL,
    is_shared INTEGER NOT NULL CHECK (is_shared IN (0, 1)),
    PRIMARY KEY (thread_id, file)
  ) WITHOUT ROWID;
  CREATE INDEX chat_files_by_file ON chat_files (file);
