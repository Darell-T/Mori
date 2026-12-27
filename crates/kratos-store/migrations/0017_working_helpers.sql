-- Never edit this file: databases in the field have already run it.
  CREATE TABLE working_helpers (
    thread_id TEXT NOT NULL REFERENCES threads (id),
    helper_id TEXT NOT NULL,
    PRIMARY KEY (thread_id, helper_id)
  ) WITHOUT ROWID;
