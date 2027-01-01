-- What the device knows of a meeting the user was invited to.
CREATE TABLE invitation (
    account        TEXT NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    uid            TEXT NOT NULL,
    -- Which occurrence of a series it is about; empty for all of it.
    occurrence     TEXT NOT NULL,
    -- The newest version seen; versions sort as text.
    latest         TEXT NOT NULL,
    answer         TEXT,
    -- The version that was answered.
    answered       TEXT,
    answered_at_ms INTEGER NOT NULL,
    PRIMARY KEY (account, uid, occurrence)
) STRICT;
