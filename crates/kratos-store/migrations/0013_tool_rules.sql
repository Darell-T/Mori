-- Never edit this file: databases in the field have already run it.
  CREATE TABLE tool_rules (
    tool TEXT NOT NULL COLLATE NOCASE PRIMARY KEY,
    rule TEXT NOT NULL CHECK (rule IN ('allow', 'ask', 'block'))
  ) WITHOUT ROWID;
