-- Never edit this file: databases in the field have already run it.
  CREATE TABLE side_chats (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    parent_id TEXT NOT NULL REFERENCES threads (id),
    CHECK (thread_id <> parent_id)
  ) WITHOUT ROWID;
