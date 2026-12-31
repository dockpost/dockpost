//! What the device knows of snoozed emails and of newsletters.

use dockpost_model::{AccountId, Email, Timestamp};
use rusqlite::{OptionalExtension, Row, params};

use crate::{Cache, Error};

/// An email that waits in the folder for snoozed ones, or has come back from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snooze {
    pub email: String,
    /// When it comes back, or when it came back once `returned`.
    pub until_ms: i64,
    pub since_ms: i64,
    pub back_to: Vec<String>,
    pub received_at_ms: i64,
    pub subject: String,
    pub returned: bool,
}

/// Someone who writes often and whom the user never wrote to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub address: String,
    pub name: Option<String>,
    pub count: u64,
    /// The newest message.
    pub email: String,
    pub last: Timestamp,
    /// Whether their mail offers to unsubscribe, if that was asked.
    pub offers: Option<bool>,
    /// It was asked of their newest message.
    pub current: bool,
}

/// By when an email is sorted: when it came in, or back from the snoozed ones.
pub(crate) const SORTED_BY: &str = "MAX(received_at_ms, COALESCE((
    SELECT until_ms FROM snooze s
    WHERE s.account = email.account AND s.email = email.remote_id AND s.returned), 0))";

fn snooze_row(row: &Row) -> rusqlite::Result<Snooze> {
    let back_to: String = row.get(3)?;
    Ok(Snooze {
        email: row.get(0)?,
        until_ms: row.get(1)?,
        since_ms: row.get(2)?,
        back_to: serde_json::from_str(&back_to).unwrap_or_default(),
        received_at_ms: row.get(4)?,
        subject: row.get(5)?,
        returned: row.get(6)?,
    })
}

impl Cache {
    pub fn snoozes(&self, account: &AccountId) -> Result<Vec<Snooze>, Error> {
        let mut statement = self.conn.prepare(
            "SELECT email, until_ms, since_ms, back_to, received_at_ms, subject, returned
             FROM snooze WHERE account = ?1",
        )?;
        let rows = statement.query_map([&account.0], snooze_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Until when an email is snoozed.
    pub fn snoozed_until(
        &self,
        account: &AccountId,
        email: &str,
    ) -> Result<Option<Timestamp>, Error> {
        let until = self.conn.query_row(
            "SELECT until_ms FROM snooze WHERE account = ?1 AND email = ?2 AND NOT returned",
            params![account.0, email],
            |row| row.get(0),
        );
        Ok(until
            .optional()?
            .and_then(|ms| Timestamp::from_millisecond(ms).ok()))
    }

    pub fn put_snooze(&self, account: &AccountId, s: &Snooze) -> Result<(), Error> {
        let back_to = serde_json::to_string(&s.back_to).expect("a list always serializes");
        self.conn.execute(
            "INSERT OR REPLACE INTO snooze
                (account, email, until_ms, since_ms, back_to, received_at_ms, subject, returned)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                account.0,
                s.email,
                s.until_ms,
                s.since_ms,
                back_to,
                s.received_at_ms,
                s.subject,
                s.returned
            ],
        )?;
        Ok(())
    }

    pub fn remove_snooze(&self, account: &AccountId, email: &str) -> Result<(), Error> {
        self.conn.execute(
            "DELETE FROM snooze WHERE account = ?1 AND email = ?2",
            params![account.0, email],
        )?;
        Ok(())
    }

    /// The email a snooze is about: some servers give it a new ID when it is moved.
    pub fn snoozed_email(&self, account: &AccountId, s: &Snooze) -> Result<Option<Email>, Error> {
        if let Some(email) = self.email(account, &s.email)? {
            return Ok(Some(email));
        }
        let moved: Option<String> = self
            .conn
            .query_row(
                "SELECT remote_id FROM email
                 WHERE account = ?1 AND received_at_ms = ?2 AND subject = ?3
                   AND remote_id NOT IN (SELECT email FROM snooze WHERE account = ?1)",
                params![account.0, s.received_at_ms, s.subject],
                |row| row.get(0),
            )
            .optional()?;
        let Some(moved) = moved else {
            return Ok(None);
        };
        self.conn.execute(
            "UPDATE snooze SET email = ?3 WHERE account = ?1 AND email = ?2",
            params![account.0, s.email, moved],
        )?;
        self.email(account, &moved)
    }

    /// Whether another email of its conversation came into the inbox after `since_ms`.
    pub fn answered_since(&self, email: &Email, since_ms: i64) -> Result<bool, Error> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM email e
                JOIN email_mailbox m ON m.account = e.account AND m.email = e.remote_id
                JOIN mailbox f ON f.account = m.account AND f.remote_id = m.mailbox
                WHERE e.account = ?1 AND e.thread = ?2 AND e.remote_id <> ?3
                  AND e.received_at_ms > ?4 AND f.role = 'inbox')",
            params![email.account.0, email.thread, email.remote_id, since_ms],
            |row| row.get(0),
        )?)
    }

    /// Those who sent at least two emails since `since` and never got one, the latest first.
    /// What is in the trash or junk does not count.
    pub fn frequent_senders(
        &self,
        account: &AccountId,
        since: Timestamp,
    ) -> Result<Vec<Sender>, Error> {
        // SQLite takes the other columns from the row that holds the one maximum.
        let mut statement = self.conn.prepare(
            "WITH me AS (SELECT lower(name) AS address FROM account WHERE id = ?1),
             written AS (
                 SELECT lower(t.address) FROM email_address t
                 JOIN email_address o ON o.account = t.account AND o.email = t.email
                 WHERE t.account = ?1 AND t.field = 'to' AND o.field = 'from'
                   AND lower(o.address) = (SELECT address FROM me)
             )
             SELECT lower(a.address), a.name, COUNT(*), e.remote_id, MAX(e.received_at_ms),
                    n.offers, n.asked_ms
             FROM email e
             JOIN email_address a ON a.account = e.account AND a.email = e.remote_id
                  AND a.field = 'from' AND a.position = 0
             LEFT JOIN newsletter n ON n.account = e.account AND n.address = lower(a.address)
             WHERE e.account = ?1 AND e.received_at_ms >= ?2 AND e.draft = 0
               AND lower(a.address) NOT IN (SELECT address FROM me)
               AND lower(a.address) NOT IN written
               AND NOT EXISTS (
                   SELECT 1 FROM email_mailbox m
                   JOIN mailbox f ON f.account = m.account AND f.remote_id = m.mailbox
                   WHERE m.account = ?1 AND m.email = e.remote_id AND f.role IN ('trash', 'junk'))
             GROUP BY lower(a.address) HAVING COUNT(*) >= 2
             ORDER BY 5 DESC",
        )?;
        let rows = statement.query_map(params![account.0, since.as_millisecond()], |row| {
            let last_ms: i64 = row.get(4)?;
            let asked: Option<i64> = row.get(6)?;
            Ok(Sender {
                address: row.get(0)?,
                name: row.get(1)?,
                count: row.get(2)?,
                email: row.get(3)?,
                last: Timestamp::from_millisecond(last_ms).unwrap_or(Timestamp::UNIX_EPOCH),
                offers: row.get(5)?,
                current: asked == Some(last_ms),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Keeps whether the newest message of `sender` offers to unsubscribe.
    pub fn put_newsletter(
        &self,
        account: &AccountId,
        sender: &Sender,
        offers: bool,
    ) -> Result<(), Error> {
        self.conn.execute(
            "INSERT OR REPLACE INTO newsletter (account, address, asked_ms, offers)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                account.0,
                sender.address,
                sender.last.as_millisecond(),
                offers
            ],
        )?;
        Ok(())
    }
}
