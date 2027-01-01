-- The organizer and the guests of an event, as the core's JSON.
CREATE TABLE event_meeting (
    account TEXT NOT NULL,
    event   TEXT NOT NULL,
    meeting TEXT NOT NULL,
    PRIMARY KEY (account, event),
    FOREIGN KEY (account, event) REFERENCES event (account, remote_id) ON DELETE CASCADE
) STRICT;
