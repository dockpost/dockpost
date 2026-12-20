-- Files attached to a draft, which move with it into the outbox and go when it does.
CREATE TABLE draft_file (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account    TEXT,
    draft      TEXT,
    outbox     INTEGER REFERENCES outbox (id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    media_type TEXT NOT NULL,
    size       INTEGER NOT NULL,
    content    BLOB NOT NULL,
    FOREIGN KEY (account, draft) REFERENCES draft (account, id) ON DELETE CASCADE,
    CHECK ((draft IS NULL) = (account IS NULL) AND (draft IS NULL) <> (outbox IS NULL))
) STRICT;

CREATE INDEX draft_file_draft ON draft_file (account, draft);
CREATE INDEX draft_file_outbox ON draft_file (outbox);
