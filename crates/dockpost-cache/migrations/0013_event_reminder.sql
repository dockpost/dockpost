-- How many minutes before an event starts to remind of it.
CREATE TABLE event_reminder (
    account TEXT NOT NULL,
    event   TEXT NOT NULL,
    minutes INTEGER NOT NULL,
    PRIMARY KEY (account, event, minutes),
    FOREIGN KEY (account, event) REFERENCES event (account, remote_id) ON DELETE CASCADE
) STRICT;
