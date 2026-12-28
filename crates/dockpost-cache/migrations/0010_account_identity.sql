-- How the user signs messages from an account: the name others see, and the signature.
CREATE TABLE account_identity (
    account   TEXT PRIMARY KEY REFERENCES account (id) ON DELETE CASCADE,
    name      TEXT NOT NULL,
    signature TEXT NOT NULL
) STRICT;
