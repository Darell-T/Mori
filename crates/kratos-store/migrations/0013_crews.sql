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
    updated_at TEXT NOT NULL
  );
  CREATE INDEX crew_runs_by_workspace ON crew_runs (workspace_id);
  CREATE TABLE crew_members (
    run_id TEXT NOT NULL REFERENCES crew_runs (id),
    slot_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('orchestrator', 'builder', 'reviewer')),
    thread_id TEXT NOT NULL REFERENCES threads (id),
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude')),
    model TEXT NOT NULL,
    effort TEXT NOT NULL CHECK (effort IN ('low', 'medium', 'high', 'xhigh', 'max', 'ultra')),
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
  CREATE TABLE crew_spec_versions (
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
    kind TEXT NOT NULL,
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
    kind TEXT NOT NULL,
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
