-- Never edit this file: databases in the field have already run it.
  CREATE TABLE helper_models (
    kind TEXT NOT NULL PRIMARY KEY CHECK (kind IN ('reader', 'builder')),
    choice TEXT NOT NULL CHECK (json_valid(choice))
  ) WITHOUT ROWID;
  CREATE TABLE helper_threads (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES threads (id),
    parent_id TEXT NOT NULL REFERENCES threads (id),
    kind TEXT NOT NULL CHECK (kind IN ('reader', 'builder')),
    CHECK (thread_id <> parent_id)
  ) WITHOUT ROWID;
  CREATE INDEX helper_threads_by_parent ON helper_threads (parent_id);
  CREATE TABLE working_helper_threads (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES helper_threads (thread_id)
  ) WITHOUT ROWID;
