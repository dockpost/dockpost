//! What the user typed into the search: words, and filters such as `from:maria` (ADR 30).

use dockpost_cache::{EmailQuery, fold};
use dockpost_model::{Account, Date, Mailbox, Role, TimeZone, Timestamp};

/// A query as typed, before its folder is looked up in each account.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Query {
    pub(crate) email: EmailQuery,
    /// Folders, by a part of their name or what they are for.
    folders: Vec<String>,
}

impl Query {
    /// Words with a filter's name and a value it takes are filters, all others are words.
    /// Quotes keep words together: `from:"Maria Lopez"`. Days are those of `zone`.
    pub(crate) fn parse(text: &str, zone: &TimeZone) -> Self {
        let (mut email, mut folders) = (EmailQuery::default(), Vec::new());
        for token in tokens(text) {
            let filter = token.split_once(':').filter(|(_, v)| !v.is_empty());
            let known = filter.is_some_and(|(name, value)| {
                let value = || value.to_owned();
                match name.to_lowercase().as_str() {
                    "from" => email.from.push(value()),
                    "to" => email.to.push(value()),
                    "subject" => email.subject.push(value()),
                    "in" => folders.push(value()),
                    "has" if value().to_lowercase().starts_with("attachment") => {
                        email.has_attachment = true;
                    }
                    "before" => match start(&value(), zone) {
                        Some(at) => email.before = Some(email.before.map_or(at, |b| b.min(at))),
                        None => return false,
                    },
                    "after" => match start(&value(), zone) {
                        Some(at) => email.since = Some(email.since.map_or(at, |s| s.max(at))),
                        None => return false,
                    },
                    _ => return false,
                }
                true
            });
            if !known {
                email.words.push(token);
            }
        }
        Self { email, folders }
    }

    /// Whether it asks for more than words, which only emails can answer.
    pub(crate) fn filters(&self) -> bool {
        !self.folders.is_empty() || self.email.filters()
    }

    /// The query with the folders it names among `all`; none of them fits no email.
    pub(crate) fn within(&self, all: &[(&Account, Vec<Mailbox>)]) -> EmailQuery {
        let mut email = self.email.clone();
        if !self.folders.is_empty() {
            let all = all.iter().flat_map(|(_, mailboxes)| mailboxes);
            let named = |m: &&Mailbox| self.folders.iter().any(|f| names(f, m));
            email.mailboxes = Some(
                all.filter(named)
                    .map(|m| (m.account.clone(), m.remote_id.clone()))
                    .collect(),
            );
        }
        email
    }
}

/// The text's parts between spaces, but for those in quotes, which go.
fn tokens(text: &str) -> Vec<String> {
    let (mut tokens, mut token, mut quoted) = (Vec::new(), String::new(), false);
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => tokens.push(std::mem::take(&mut token)),
            c => token.push(c),
        }
    }
    tokens.push(token);
    tokens.retain(|t| !t.trim().is_empty());
    tokens
}

/// When a day, a month or a year begins, such as `2026-12-01`, `2026-12` or `2026`.
fn start(text: &str, zone: &TimeZone) -> Option<Timestamp> {
    let day = match text.len() {
        4 => format!("{text}-01-01"),
        7 => format!("{text}-01"),
        _ => text.to_owned(),
    };
    let day: Date = day.parse().ok()?;
    Some(day.to_zoned_datetime(zone.clone()).ok()?.timestamp())
}

fn names(folder: &str, mailbox: &Mailbox) -> bool {
    let role = match fold(folder).as_str() {
        "inbox" => Some(Role::Inbox),
        "archive" => Some(Role::Archive),
        "drafts" => Some(Role::Drafts),
        "sent" => Some(Role::Sent),
        "junk" | "spam" => Some(Role::Junk),
        "trash" => Some(Role::Trash),
        _ => None,
    };
    (role.is_some() && mailbox.role == role) || fold(&mailbox.name).contains(&fold(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_filters_from_words() {
        let parse = |text| Query::parse(text, &TimeZone::UTC);
        let owned = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();

        let query = parse(
            r#"budget From:"Maria Lopez" has:attachments after:2026-12 before:2027 in:inbox"#,
        );
        assert_eq!(query.email.words, ["budget"]);
        assert_eq!(query.email.from, ["Maria Lopez"]);
        assert!(query.email.has_attachment && query.filters());
        assert_eq!(query.email.since, "2026-12-01T00:00:00Z".parse().ok());
        assert_eq!(query.email.before, "2027-01-01T00:00:00Z".parse().ok());
        assert_eq!(query.folders, ["inbox"]);

        // What no filter takes stays a word, so nothing typed is ignored.
        for word in [
            "from:",
            "before:soon",
            "has:fun",
            "https://example.com",
            "12:30",
        ] {
            let query = parse(word);
            assert_eq!(query.email.words, [word]);
            assert!(!query.filters());
        }
        assert_eq!(
            parse(r#""status report" 12"#).email.words,
            owned(&["status report", "12"])
        );
    }
}
