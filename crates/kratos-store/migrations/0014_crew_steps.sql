-- Never edit this file: databases in the field have already run it.
  ALTER TABLE crew_spec_versions RENAME TO crew_plan_versions;
  ALTER TABLE crew_runs ADD COLUMN step TEXT NOT NULL DEFAULT '{"kind":"write_plan"}' CHECK (json_valid(step));
  ALTER TABLE crew_runs ADD COLUMN step_starts_after INTEGER NOT NULL DEFAULT 0 CHECK (step_starts_after >= 0);
  CREATE TABLE crew_feed_v14 (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    seq INTEGER NOT NULL CHECK (seq >= 1),
    slot_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('orchestrator', 'builder', 'reviewer')),
    kind TEXT NOT NULL CHECK (kind IN (
      'run_stopped',
      'breaker_tripped',
      'approval_requested',
      'approval_resolved',
      'question_asked',
      'question_resolved',
      'usage_limit_waiting',
      'usage_limit_cancelled',
      'mcp_isolation_warning',
      'tool_failed',
      'set_contract',
      'dispatch_builder',
      'declare_done',
      'send_back',
      'ready',
      'submit_review',
      'paused_by_restart',
      'resumed_by_user'
    )),
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
  ) WITHOUT ROWID;
  INSERT INTO crew_feed_v14 (run_id, seq, slot_id, role, kind, summary, created_at)
    SELECT run_id, seq, slot_id, role, kind, summary, created_at FROM crew_feed;
  DROP TABLE crew_feed;
  ALTER TABLE crew_feed_v14 RENAME TO crew_feed;
