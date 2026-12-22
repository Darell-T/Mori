-- Never edit this file: databases in the field have already run it.
  CREATE TABLE crew_feed_v16 (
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
      'resumed_by_user',
      'dispute_finding'
    )),
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
  ) WITHOUT ROWID;
  INSERT INTO crew_feed_v16 (run_id, seq, slot_id, role, kind, summary, created_at)
    SELECT run_id, seq, slot_id, role, kind, summary, created_at FROM crew_feed;
  DROP TABLE crew_feed;
  ALTER TABLE crew_feed_v16 RENAME TO crew_feed;
