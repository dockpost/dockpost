//! Finding emails, events, tasks and contacts by the words they contain, across accounts.

use std::fmt::Write;

use dockpost_model::{AccountId, Contact, Email, Event, Task, Timestamp};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, params_from_iter};

use crate::{
    CONTACT_COLUMNS, Cache, EMAIL_COLUMNS, EVENT_COLUMNS, Error, TASK_COLUMNS, contact_row,
    email_row, event_row, task_row,
};

/// Text as the search compares it: lower case by Unicode's rules, where SQLite's own
/// `lower()` and `LIKE` know only ASCII letters, and ß as ss.
pub fn fold(text: &str) -> String {
    text.to_lowercase().replace('ß', "ss")
}

/// Adds `fold(text)` to SQL. NULL stays NULL.
pub(crate) fn register(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        "fold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|text| fold(&text))),
    )
}

/// A `WHERE` clause that holds when every word satisfies one of `tests`, and the row
/// belongs to one of `accounts`; with its parameters. In a test, `{w}` stands for the
/// word as a folded `LIKE` pattern, for comparing with `fold(column)`.
// ponytail: LIKE scans every row; an FTS5 index once caches hold some 100k messages.
fn matching(words: &[&str], tests: &[&str], accounts: &[AccountId]) -> (String, Vec<String>) {
    let mut values = Vec::new();
    let mut clauses = Vec::new();
    for word in words {
        values.push(pattern(word));
        let pattern = format!("?{} ESCAPE '\\'", values.len());
        let any: Vec<String> = tests.iter().map(|t| t.replace("{w}", &pattern)).collect();
        clauses.push(format!("({})", any.join(" OR ")));
    }
    let first = values.len() + 1;
    let placeholders: Vec<String> = (first..first + accounts.len())
        .map(|n| format!("?{n}"))
        .collect();
    values.extend(accounts.iter().map(|a| a.0.clone()));
    clauses.push(format!("account IN ({})", placeholders.join(", ")));
    (clauses.join(" AND "), values)
}

/// What emails to look for: those that meet all of it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EmailQuery {
    /// Anywhere in the email.
    pub words: Vec<String>,
    /// Each in a sender's name or address.
    pub from: Vec<String>,
    /// Each in the name or address of someone it went to.
    pub to: Vec<String>,
    /// Each in the subject.
    pub subject: Vec<String>,
    /// In one of these folders, by account and ID.
    pub mailboxes: Option<Vec<(AccountId, String)>>,
    pub since: Option<Timestamp>,
    pub before: Option<Timestamp>,
    pub has_attachment: bool,
}

impl EmailQuery {
    /// Whether it asks for more than words.
    pub fn filters(&self) -> bool {
        *self
            != Self {
                words: self.words.clone(),
                ..Self::default()
            }
    }

    /// Whether the email meets what can be told from it: all but the words and `to`, as it may
    /// have gone to more people than it names.
    pub fn fits(&self, email: &Email) -> bool {
        let sender = |word: &String| {
            let word = fold(word);
            (email.from.iter()).any(|a| {
                fold(&a.email).contains(&word)
                    || a.name.as_ref().is_some_and(|n| fold(n).contains(&word))
            })
        };
        let subject = fold(&email.subject);
        self.from.iter().all(sender)
            && self
                .subject
                .iter()
                .all(|word| subject.contains(&fold(word)))
            && self.mailboxes.as_ref().is_none_or(|folders| {
                (folders.iter()).any(|(a, id)| *a == email.account && email.mailboxes.contains(id))
            })
            && self.since.is_none_or(|since| email.received_at >= since)
            && self.before.is_none_or(|before| email.received_at < before)
            && (!self.has_attachment || email.has_attachment)
    }

    /// The part of a `WHERE` clause beyond the words; adds its parameters to `values`.
    fn clause(&self, values: &mut Vec<String>) -> String {
        let mut clause = String::new();
        let mut like = |test: &str, words: &[String]| {
            for word in words {
                values.push(pattern(word));
                let word = format!("?{} ESCAPE '\\'", values.len());
                let _ = write!(clause, " AND {}", test.replace("{w}", &word));
            }
        };
        let person = |field: &str| {
            format!(
                "EXISTS (SELECT 1 FROM email_address a
                   WHERE a.account = email.account AND a.email = email.remote_id
                     AND a.field = '{field}' AND (fold(a.address) LIKE {{w}} OR fold(a.name) LIKE {{w}}))"
            )
        };
        like(&person("from"), &self.from);
        like(&person("to"), &self.to);
        like("fold(subject) LIKE {w}", &self.subject);
        if let Some(folders) = &self.mailboxes {
            let mut any = vec!["0".to_owned()];
            for (account, id) in folders {
                values.push(account.0.clone());
                values.push(id.clone());
                let n = values.len();
                any.push(format!("(m.account = ?{} AND m.mailbox = ?{n})", n - 1));
            }
            let _ = write!(
                clause,
                " AND EXISTS (SELECT 1 FROM email_mailbox m
                    WHERE m.account = email.account AND m.email = email.remote_id AND ({}))",
                any.join(" OR ")
            );
        }
        if let Some(since) = self.since {
            let _ = write!(clause, " AND received_at_ms >= {}", since.as_millisecond());
        }
        if let Some(before) = self.before {
            let _ = write!(clause, " AND received_at_ms < {}", before.as_millisecond());
        }
        if self.has_attachment {
            clause.push_str(" AND has_attachment");
        }
        clause
    }
}

/// The word as a folded `LIKE` pattern that finds it anywhere.
fn pattern(word: &str) -> String {
    let escaped = fold(word)
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

impl Cache {
    /// The emails of `accounts` that fit. Words are looked for in the subject, preview, senders,
    /// recipients, stored body and names of known attachments: first those whose subject is just that, then those whose subject
    /// has several words in a row, each the newest first.
    pub fn search_emails(
        &self,
        query: &EmailQuery,
        accounts: &[AccountId],
        limit: u64,
    ) -> Result<Vec<Email>, Error> {
        if *query == EmailQuery::default() || accounts.is_empty() {
            return Ok(Vec::new());
        }
        let words: Vec<&str> = query.words.iter().map(String::as_str).collect();
        let (mut clause, mut values) = matching(
            &words,
            &[
                "fold(subject) LIKE {w}",
                "fold(preview) LIKE {w}",
                "EXISTS (SELECT 1 FROM email_address a
                   WHERE a.account = email.account AND a.email = email.remote_id
                     AND (fold(a.address) LIKE {w} OR fold(a.name) LIKE {w}))",
                "EXISTS (SELECT 1 FROM email_body b
                   WHERE b.account = email.account AND b.email = email.remote_id
                     AND b.words LIKE {w})",
                "EXISTS (SELECT 1 FROM attachment f
                   WHERE f.account = email.account AND f.email = email.remote_id
                     AND fold(f.name) LIKE {w})",
            ],
            accounts,
        );
        clause.push_str(&query.clause(&mut values));
        values.push(fold(&words.join(" ")));
        let phrase = values.len();
        let several = words.len() > 1;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EMAIL_COLUMNS}, email.account FROM email WHERE {clause}
             ORDER BY fold(trim(subject)) = ?{phrase} DESC,
                      ({several} AND instr(fold(subject), ?{phrase}) > 0) DESC,
                      received_at_ms DESC, remote_id LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(params_from_iter(&values), |row| {
            email_row(&AccountId(row.get(11)?), row)
        })?;
        let emails: Vec<Email> = rows.collect::<Result<_, _>>()?;
        emails.into_iter().map(|e| self.complete(e)).collect()
    }

    /// People in the emails of `accounts` whose name or address contains every word, as name
    /// and address: those written to most often first, then the most recent.
    pub fn people(
        &self,
        words: &[&str],
        accounts: &[AccountId],
        limit: u64,
    ) -> Result<Vec<(Option<String>, String)>, Error> {
        if words.is_empty() || accounts.is_empty() {
            return Ok(Vec::new());
        }
        let (clause, values) = matching(
            words,
            &["fold(address) LIKE {w}", "fold(name) LIKE {w}"],
            accounts,
        );
        // SQLite takes `name` from the row that holds the one maximum: the latest with a name.
        let mut stmt = self.conn.prepare(&format!(
            "SELECT name, address, MAX(CASE WHEN name IS NULL THEN 0 ELSE at END)
             FROM (SELECT a.account, a.name, a.address, e.received_at_ms AS at,
                          a.field = 'to' AND (a.account, a.email) IN (
                              SELECT o.account, o.email FROM email_address o
                              JOIN account ON account.id = o.account
                              WHERE o.field = 'from' AND lower(o.address) = lower(account.name)
                          ) AS written
                   FROM email_address a
                   JOIN email e ON e.account = a.account AND e.remote_id = a.email)
             WHERE {clause}
             GROUP BY lower(address)
             ORDER BY SUM(written) DESC, 3 DESC LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(params_from_iter(&values), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Events of `accounts` whose title, location or description contain every word: one
    /// occurrence per series, the one nearest to `now`; upcoming ones first.
    pub fn search_events(
        &self,
        words: &[&str],
        accounts: &[AccountId],
        now: Timestamp,
        limit: u64,
    ) -> Result<Vec<Event>, Error> {
        if words.is_empty() || accounts.is_empty() {
            return Ok(Vec::new());
        }
        let (clause, values) = matching(
            words,
            &[
                "fold(title) LIKE {w}",
                "fold(location) LIKE {w}",
                "fold(description) LIKE {w}",
            ],
            accounts,
        );
        let now = now.as_millisecond();
        // SQLite fills the other columns from the row that has the min().
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {EVENT_COLUMNS}, min(abs(start_ms - {now})) AS distance
             FROM event WHERE {clause}
             GROUP BY account, coalesce(series, remote_id)
             ORDER BY end_ms < {now}, distance LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(params_from_iter(&values), event_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Tasks of `accounts` whose title or notes contain every word, open ones first.
    pub fn search_tasks(
        &self,
        words: &[&str],
        accounts: &[AccountId],
        limit: u64,
    ) -> Result<Vec<Task>, Error> {
        if words.is_empty() || accounts.is_empty() {
            return Ok(Vec::new());
        }
        let (clause, values) = matching(
            words,
            &["fold(title) LIKE {w}", "fold(notes) LIKE {w}"],
            accounts,
        );
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM task WHERE {clause}
             ORDER BY done, due IS NULL, due, title, remote_id LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(params_from_iter(&values), task_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Contacts of `accounts` that contain every word, by name.
    pub fn search_contacts(
        &self,
        words: &[&str],
        accounts: &[AccountId],
        limit: u64,
    ) -> Result<Vec<Contact>, Error> {
        if words.is_empty() || accounts.is_empty() {
            return Ok(Vec::new());
        }
        let (clause, values) = matching(
            words,
            &["EXISTS (SELECT 1 FROM json_tree(person)
                 WHERE type = 'text' AND key NOT IN ('id', 'label') AND fold(atom) LIKE {w})"],
            accounts,
        );
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CONTACT_COLUMNS} FROM contact WHERE {clause}
             ORDER BY fold(person ->> 'name'), remote_id LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(params_from_iter(&values), contact_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The email addresses of contacts of `accounts` whose name, company or address contains
    /// every word, as name and address.
    pub fn people_in_contacts(
        &self,
        words: &[&str],
        accounts: &[AccountId],
        limit: u64,
    ) -> Result<Vec<(Option<String>, String)>, Error> {
        if words.is_empty() || accounts.is_empty() {
            return Ok(Vec::new());
        }
        let (clause, values) = matching(
            words,
            &[
                "fold(person ->> 'name') LIKE {w}",
                "fold(person ->> 'company') LIKE {w}",
                "fold(e.value ->> 'value') LIKE {w}",
            ],
            accounts,
        );
        let mut stmt = self.conn.prepare(&format!(
            "SELECT person ->> 'name', e.value ->> 'value'
             FROM contact, json_each(person, '$.emails') e WHERE {clause}
             GROUP BY lower(e.value ->> 'value')
             ORDER BY fold(person ->> 'name'), e.key LIMIT {limit}"
        ))?;
        let rows = stmt.query_map(params_from_iter(&values), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
