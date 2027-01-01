//! What the device knows of meetings the user was invited to.

use dockpost_model::AccountId;
use rusqlite::{OptionalExtension, params};

use crate::{Cache, Error};

/// A meeting, or one occurrence of it, as far as invitations to it were seen here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meeting {
    /// The newest version seen; versions sort as text.
    pub latest: String,
    /// The last answer, and the version it was given to.
    pub answer: Option<(String, String)>,
    pub answered_at_ms: i64,
}

impl Cache {
    pub fn meeting(
        &self,
        account: &AccountId,
        uid: &str,
        occurrence: &str,
    ) -> Result<Option<Meeting>, Error> {
        let row = self.conn.query_row(
            "SELECT latest, answer, answered, answered_at_ms FROM invitation
             WHERE account = ?1 AND uid = ?2 AND occurrence = ?3",
            params![account.0, uid, occurrence],
            |row| {
                let answer: Option<String> = row.get(1)?;
                Ok(Meeting {
                    latest: row.get(0)?,
                    answer: answer.zip(row.get(2)?),
                    answered_at_ms: row.get(3)?,
                })
            },
        );
        Ok(row.optional()?)
    }

    pub fn put_meeting(
        &self,
        account: &AccountId,
        uid: &str,
        occurrence: &str,
        meeting: &Meeting,
    ) -> Result<(), Error> {
        let (answer, answered) = meeting.answer.clone().unzip();
        self.conn.execute(
            "INSERT OR REPLACE INTO invitation
                (account, uid, occurrence, latest, answer, answered, answered_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                account.0,
                uid,
                occurrence,
                meeting.latest,
                answer,
                answered,
                meeting.answered_at_ms
            ],
        )?;
        Ok(())
    }
}
