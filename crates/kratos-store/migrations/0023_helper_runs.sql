CREATE TABLE helper_runs (
    thread_id TEXT NOT NULL PRIMARY KEY REFERENCES helper_threads (thread_id),
    run_id TEXT NOT NULL,
    started_after_seq INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE helper_deliveries (
    thread_id TEXT NOT NULL REFERENCES helper_threads (thread_id),
    delivery_key TEXT NOT NULL,
    owner TEXT NOT NULL CHECK (owner IN ('unclaimed', 'follow', 'wait')),
    report_message_id TEXT,
    PRIMARY KEY (thread_id, delivery_key)
) WITHOUT ROWID;
