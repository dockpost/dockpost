-- Whether a sender's mail offers to unsubscribe, as their message of `asked_ms` says.
CREATE TABLE newsletter (
    account  TEXT NOT NULL REFERENCES account (id) ON DELETE CASCADE,
    address  TEXT NOT NULL,
    asked_ms INTEGER NOT NULL,
    offers   INTEGER NOT NULL,
    PRIMARY KEY (account, address)
) STRICT;
