CREATE TABLE address_book (
    account    TEXT NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    remote_id  TEXT NOT NULL,
    name       TEXT NOT NULL,
    is_default INTEGER NOT NULL,
    read_only  INTEGER NOT NULL,
    PRIMARY KEY (account, remote_id)
) STRICT;

CREATE TABLE contact (
    account   TEXT NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    remote_id TEXT NOT NULL,
    book      TEXT NOT NULL,
    -- The model's `Person` as JSON.
    person    TEXT NOT NULL,
    more      INTEGER NOT NULL,
    PRIMARY KEY (account, remote_id)
) STRICT;
