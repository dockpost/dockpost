CREATE TABLE snooze (
    account        TEXT NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    email          TEXT NOT NULL,
    -- When it comes back, or when it came back once `returned`.
    until_ms       INTEGER NOT NULL,
    since_ms       INTEGER NOT NULL,
    -- The mailboxes it goes back to, as JSON.
    back_to        TEXT NOT NULL,
    -- By these it is found again: some servers give a moved message a new ID.
    received_at_ms INTEGER NOT NULL,
    subject        TEXT NOT NULL,
    returned       INTEGER NOT NULL,
    PRIMARY KEY (account, email)
) STRICT;
