-- Never edit this file: databases in the field have already run it.
CREATE TABLE crew_commits (
  run_id TEXT NOT NULL REFERENCES crew_runs (id),
  round INTEGER NOT NULL CHECK (round >= 1),
  commit_sha TEXT NOT NULL,
  slot_id TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('orchestrator', 'builder', 'reviewer')),
  thread_id TEXT NOT NULL REFERENCES threads (id),
  created_at TEXT NOT NULL,
  PRIMARY KEY (run_id, round)
) WITHOUT ROWID;
