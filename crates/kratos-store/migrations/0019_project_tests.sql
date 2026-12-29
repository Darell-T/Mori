-- Never edit this file: databases in the field have already run it.
  CREATE TABLE project_tests (
    workspace_id TEXT NOT NULL PRIMARY KEY REFERENCES workspaces (id),
    command TEXT CHECK (command <> ''),
    run_when TEXT NOT NULL CHECK (run_when IN ('asked', 'filesChanged'))
  ) WITHOUT ROWID;
