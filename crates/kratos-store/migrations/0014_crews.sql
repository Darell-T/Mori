-- Never edit this file: databases in the field have already run it.
  CREATE TABLE crew_runs (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces (id),
    title TEXT NOT NULL,
    prompt TEXT NOT NULL,
    crew_branch TEXT NOT NULL,
    base_commit TEXT NOT NULL,
    run_dir TEXT NOT NULL,
    run_state TEXT NOT NULL CHECK (json_valid(run_state)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    step TEXT NOT NULL DEFAULT '{"kind":"write_plan"}' CHECK (json_valid(step)),
    step_starts_after INTEGER NOT NULL DEFAULT 0 CHECK (step_starts_after >= 0)
  );
  CREATE INDEX crew_runs_by_workspace ON crew_runs (workspace_id);
  CREATE TABLE crew_members (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    slot_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('orchestrator', 'builder', 'reviewer')),
    thread_id TEXT NOT NULL REFERENCES threads (id),
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, slot_id)
  ) WITHOUT ROWID;
  CREATE UNIQUE INDEX crew_members_by_thread ON crew_members (thread_id);
  CREATE TABLE crew_contract_versions (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    version INTEGER NOT NULL CHECK (version >= 1),
    contract TEXT NOT NULL CHECK (json_valid(contract)),
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, version)
  ) WITHOUT ROWID;
  CREATE TABLE crew_plan_versions (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    version INTEGER NOT NULL CHECK (version >= 1),
    markdown TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, version)
  ) WITHOUT ROWID;
  CREATE TABLE crew_board_items (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    seq INTEGER NOT NULL CHECK (seq >= 1),
    post_id TEXT NOT NULL,
    author_slot TEXT NOT NULL,
    author_role TEXT NOT NULL CHECK (author_role IN ('orchestrator', 'builder', 'reviewer')),
    kind TEXT NOT NULL CHECK (kind IN ('note', 'question', 'guidance', 'clarification', 'escalation')),
    body TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, seq),
    UNIQUE (run_id, post_id)
  ) WITHOUT ROWID;
  CREATE TABLE crew_findings (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    finding_id TEXT NOT NULL,
    round INTEGER NOT NULL CHECK (round >= 1),
    payload TEXT NOT NULL CHECK (json_valid(payload)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, finding_id)
  ) WITHOUT ROWID;
  CREATE TABLE crew_feed (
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
      'dispute_finding',
      'test_files_put_back',
      'old_tests_not_compared'
    )),
    summary TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (run_id, seq)
  ) WITHOUT ROWID;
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
  CREATE TABLE crew_base_tests (
    run_id TEXT NOT NULL PRIMARY KEY REFERENCES crew_runs (id),
    base_tests TEXT NOT NULL CHECK (json_valid(base_tests))
  ) WITHOUT ROWID;
