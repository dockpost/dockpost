-- Bodies kept for reading without a connection. `words` is what the search compares: the
-- text without markup, folded; it comes before `html` so a search need not read past that.
CREATE TABLE email_body (
    account      TEXT NOT NULL,
    email        TEXT NOT NULL,
    stored_at_ms INTEGER NOT NULL,
    words        TEXT NOT NULL,
    text         TEXT,
    html         TEXT,
    PRIMARY KEY (account, email),
    FOREIGN KEY (account, email) REFERENCES email (account, remote_id) ON DELETE CASCADE
) STRICT;
