//! A provider for the add-on host's tests: the account's remote id picks how it
//! misbehaves (`loop`, `allocate`); any other id syncs nothing, successfully. Signing in
//! offers `org.example.tickets`, a contract that is not mail. `database` counts its
//! syncs in its own database and reports the count as a mailbox's `total`, and whether
//! reaching another database failed as its `unread` (1).
//!
//! Its calendar keeps events in its own database and expands recurring ones the way a
//! server would: every occurrence `<series>/<n>`, one day, week, month (30 days) or year
//! (365 days) apart.
//!
//! A saved draft's id tells which way it came: `text` through `mail-store`, `html:<body>`
//! through `mail-html`.
//!
//! Every email has one attachment, `report.pdf`, at `<server>/files/<email>`; the email
//! `elsewhere` names a URL on another origin instead.
//!
//! Every email went to `to@example.com` with a copy to `cc@example.com`; `gone` is no longer
//! there. `list`, `page` and `address` come from a mailing list that is left with one click,
//! on a page and by mail. Removing the email `kept` is refused.
//!
//! `pictured` shows an image, `logo.png`, inside its text, lists it as an attachment too, and
//! answers another email.
//!
//! `recent` syncs two emails of the moment, `r1` and `r2`, in three rounds. Its server finds
//! `r1` and `old`, which no sync brings, for every search.
//!
//! A message with files uploads each to `<server>/upload`, as `<name>|<bytes>|<base64>`,
//! then is sent. A file called `elsewhere` goes to another origin, `beyond` names bytes
//! past its end, and `endless` is uploaded again and again.
//!
//! An account at an `imap` server signs in at that and the `smtp` one. Its attachments have no
//! URL: they are what the server sends after `FETCH <id>` until it closes. A message with files
//! goes out as `DATA `, the first file and a line's end. It waits for news after `IDLE`.
//! It offers calendars if its `caldav` server answers a PROPFIND, and contacts if its `carddav`
//! server does.
//!
//! The invitation in an email is what the server has at `<server>/invitations/<email>`; for the
//! email `served` the server does everything. Answers go to `<server>/answers`, and iCalendar
//! objects into its own database, except into a calendar that refuses: UID `refused`.
//!
//! Its server invites nobody, unless the account is `invites`. An event with guests is an iCalendar
//! object with the event's ID, and mails to guests go to `<server>/meetings`.
//!
//! Its contacts are in its own database, in the address books `personal` and `team`, which is
//! read-only. An update changes the fields it names only.

wit_bindgen::generate!({
    inline: "
        package test:provider;
        world test {
            include dockpost:provider/mail-and-calendar-provider@1.15.0;
            export dockpost:provider/calendar-reminders@1.15.0;
            export dockpost:provider/mail-html@1.15.0;
            export dockpost:provider/mail-attachments@1.15.0;
            export dockpost:provider/mail-files@1.15.0;
            export dockpost:provider/mail-recipients@1.15.0;
            export dockpost:provider/mail-headers@1.15.0;
            export dockpost:provider/mail-headers-many@1.15.0;
            export dockpost:provider/contacts-store@1.15.0;
            export dockpost:provider/mail-bodies@1.15.0;
            export dockpost:provider/mail-search@1.15.0;
            export dockpost:provider/mail-embedded@1.15.0;
            export dockpost:provider/mail-folders@1.15.0;
            export dockpost:provider/mail-rules@1.15.0;
            export dockpost:provider/mail-attachment-data@1.15.0;
            export dockpost:provider/mail-watch@1.15.0;
            export dockpost:provider/mail-find@1.15.0;
            export dockpost:provider/mail-source@1.15.0;
            export dockpost:provider/mail-invitations@1.15.0;
            export dockpost:provider/mail-answers@1.15.0;
            export dockpost:provider/calendar-files@1.15.0;
            export dockpost:provider/calendar-guests@1.15.0;
            export dockpost:provider/mail-meetings@1.15.0;
        }
    ",
    path: "../../wit",
    world: "test:provider/test",
    generate_all,
});

use dockpost::provider::connections::{self, Connection};
use dockpost::provider::{database, http, servers};
use exports::dockpost::provider::account::{self, SignedIn};
use exports::dockpost::provider::calendar_files as objects;
use exports::dockpost::provider::calendar_guests as guests;
use exports::dockpost::provider::calendar_reminders as reminders;
use exports::dockpost::provider::calendar_store as calendar;
use exports::dockpost::provider::contacts_store as contacts;
use exports::dockpost::provider::mail_attachment_data as data;
use exports::dockpost::provider::mail_attachments::Attachment;
use exports::dockpost::provider::mail_files as sending;
use exports::dockpost::provider::mail_find::Query;
use exports::dockpost::provider::mail_invitations as invitations;
use exports::dockpost::provider::mail_rules::{Rule, Rules};
use exports::dockpost::provider::mail_source::Location;
use exports::dockpost::provider::mail_store::{self as store, Account, Changes, Error, States};
use exports::dockpost::provider::mail_watch::{self as watch, News};

struct Test;

impl account::Guest for Test {
    /// The server's answer to a PROPFIND is the account's name; the core keeps credentials to itself.
    fn sign_in(server: String) -> Result<SignedIn, account::Error> {
        if server.starts_with("imap") {
            for service in ["imap", "smtp"] {
                connections::open(service).map_err(|e| match e {
                    connections::Error::Unauthorized => account::Error::Unauthorized,
                    connections::Error::NotPermitted(e) => account::Error::NotPermitted(e),
                    connections::Error::Failed(e) => account::Error::Unreachable(e),
                })?;
            }
            return Ok(SignedIn {
                remote_id: "jane".to_owned(),
                name: connections::address(),
                server,
                contracts: std::iter::once("mail.store")
                    .chain(answers("caldav").then_some("calendar.store"))
                    .chain(answers("carddav").then_some("contacts.store"))
                    .map(str::to_owned)
                    .collect(),
            });
        }
        let mut request = http::Request {
            method: http::Method::Other("PROPFIND".to_owned()),
            url: server.clone(),
            headers: vec![("Authorization".to_owned(), "Basic forged".to_owned())],
            body: None,
        };
        if !matches!(http::send(&request), Err(http::Error::NotPermitted(_))) {
            return Err(account::Error::Failed(
                "the core let a provider set authorization".into(),
            ));
        }
        request.headers = vec![("depth".to_owned(), "0".to_owned())];
        let response =
            http::send(&request).map_err(|e| account::Error::Failed(format!("{e:?}")))?;
        match response.status {
            200 => Ok(SignedIn {
                remote_id: "me".to_owned(),
                name: response.body.trim().to_owned(),
                server,
                contracts: vec!["org.example.tickets".to_owned()],
            }),
            401 => Err(account::Error::Unauthorized),
            status => Err(account::Error::Failed(format!("HTTP {status}"))),
        }
    }
}

/// Whether the account's server for `service` lets it in.
fn answers(service: &str) -> bool {
    let Some(url) = servers::url(service) else {
        return false;
    };
    let request = http::Request {
        method: http::Method::Other("PROPFIND".to_owned()),
        url,
        headers: Vec::new(),
        body: None,
    };
    http::send(&request).is_ok_and(|response| response.status == 207)
}

impl store::Guest for Test {
    fn sync(account: Account, states: States) -> Result<Changes, Error> {
        match account.remote_id.as_str() {
            "loop" => loop {
                std::hint::black_box(());
            },
            "database" => {
                database::execute("CREATE TABLE IF NOT EXISTS visit (at INTEGER)", &[])
                    .map_err(Error::Failed)?;
                database::execute("INSERT INTO visit VALUES (1)", &[]).map_err(Error::Failed)?;
                let rows =
                    database::query("SELECT count(*) FROM visit", &[]).map_err(Error::Failed)?;
                let Some(database::Value::Integer(count)) = rows.rows[0].first().cloned() else {
                    return Err(Error::Failed("no count".to_owned()));
                };
                let escaped = database::query("SELECT * FROM account", &[]).is_ok()
                    || database::execute("ATTACH DATABASE 'cache.db' AS cache", &[]).is_ok();
                Ok(Changes {
                    mailboxes_complete: false,
                    mailboxes: vec![store::Mailbox {
                        id: "visits".to_owned(),
                        name: "visits".to_owned(),
                        parent: None,
                        role: None,
                        sort_order: 0,
                        total: count as u64,
                        unread: u64::from(!escaped),
                    }],
                    removed_mailboxes: Vec::new(),
                    emails_reset: false,
                    emails: Vec::new(),
                    removed_emails: Vec::new(),
                    states,
                    more: false,
                })
            }
            "recent" => {
                let round = match states.emails.as_deref() {
                    None => 1,
                    Some(round) => round.parse::<usize>().unwrap_or(0) + 1,
                };
                let now = std::time::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .as_millis() as i64;
                let found = ["r1", "r2"].get(round - 1);
                Ok(Changes {
                    mailboxes_complete: false,
                    mailboxes: Vec::new(),
                    removed_mailboxes: Vec::new(),
                    emails_reset: false,
                    emails: found.map(|id| email(id, now)).into_iter().collect(),
                    removed_emails: Vec::new(),
                    states: States {
                        mailboxes: None,
                        emails: Some(round.to_string()),
                    },
                    more: round < 3,
                })
            }
            "allocate" => {
                let mut held = Vec::new();
                loop {
                    held.push(std::hint::black_box(vec![1_u8; 1 << 20]));
                }
            }
            _ => Ok(Changes {
                mailboxes_complete: false,
                mailboxes: Vec::new(),
                removed_mailboxes: Vec::new(),
                emails_reset: false,
                emails: Vec::new(),
                removed_emails: Vec::new(),
                states,
                more: false,
            }),
        }
    }

    fn body(_: Account, email: String) -> Result<Option<store::MessageBody>, Error> {
        if email == "pictured" {
            return Ok(Some(store::MessageBody {
                html: Some("<p>Look: <img src=\"cid:logo%40example.com\"></p>".to_owned()),
                text: None,
            }));
        }
        Ok((email != "gone").then(|| store::MessageBody {
            html: Some(
                "<title>Hi</title><p onclick=\"x()\">Hello <b>you</b><img src=\"https://t.example/p.gif\"></p>"
                    .to_owned(),
            ),
            text: Some("Hello you".to_owned()),
        }))
    }

    fn update(_: Account, _: String, _: store::EmailUpdate) -> Result<(), Error> {
        Ok(())
    }

    fn save_draft(_: Account, _: store::Outgoing) -> Result<String, Error> {
        Ok("text".to_owned())
    }

    fn submit(_: Account, _: store::Outgoing) -> Result<(), Error> {
        Ok(())
    }

    fn remove(_: Account, email: String) -> Result<(), Error> {
        match email.as_str() {
            "kept" => Err(Error::Failed("the server keeps it".to_owned())),
            _ => Ok(()),
        }
    }

    fn push_url(_: Account) -> Result<Option<String>, Error> {
        Ok(None)
    }

    fn is_change(_: Account, _: String, _: String) -> bool {
        false
    }
}

const DAY: i64 = 86_400_000;

fn email(id: &str, received_at: i64) -> store::Email {
    store::Email {
        id: id.to_owned(),
        thread: id.to_owned(),
        mailboxes: vec!["inbox".to_owned()],
        flags: store::Flags {
            seen: false,
            flagged: false,
            answered: false,
            draft: false,
        },
        from: Vec::new(),
        to: Vec::new(),
        subject: format!("Subject {id}"),
        received_at,
        preview: String::new(),
        size: 0,
        has_attachment: false,
    }
}

impl exports::dockpost::provider::mail_bodies::Guest for Test {
    fn bodies(_: Account, emails: Vec<String>) -> Result<Vec<(String, store::MessageBody)>, Error> {
        let body = |id: String| {
            let html = Some(format!("<p>The <b>hidden</b> words of {id}</p>"));
            (id, store::MessageBody { html, text: None })
        };
        Ok(emails.into_iter().map(body).collect())
    }
}

impl exports::dockpost::provider::mail_search::Guest for Test {
    fn search(_: Account, _: Vec<String>, limit: u32) -> Result<Vec<store::Email>, Error> {
        let found = [email("r1", 0), email("old", 0)];
        Ok(found.into_iter().take(limit as usize).collect())
    }
}

impl exports::dockpost::provider::mail_find::Guest for Test {
    fn find(account: Account, query: Query, limit: u32) -> Result<Vec<store::Email>, Error> {
        if query.from.is_empty() && query.to.is_empty() && query.subject.is_empty() {
            return <Test as exports::dockpost::provider::mail_search::Guest>::search(
                account,
                query.words,
                limit,
            );
        }
        // More than fits, as from a server that knows only words.
        Ok(vec![email("r1", 0), email("old", 0)])
    }
}

impl exports::dockpost::provider::mail_source::Guest for Test {
    fn source(account: Account, email: String) -> Result<Option<Location>, Error> {
        Ok(match email.as_str() {
            "gone" => None,
            "raw" => Some(Location::Data(b"Subject: raw\r\n\r\ncaf\xe9\r\n".to_vec())),
            _ => {
                let server = account.server.trim_end_matches('/');
                Some(Location::Url(format!("{server}/source/{email}")))
            }
        })
    }
}

fn ask(method: http::Method, url: String, body: Option<String>) -> Result<http::Response, Error> {
    let headers = vec![("content-type".to_owned(), "text/plain".to_owned())];
    let request = http::Request {
        method,
        url,
        headers,
        body,
    };
    http::send(&request).map_err(|e| Error::Failed(format!("{e:?}")))
}

impl invitations::Guest for Test {
    fn find(account: Account, email: String) -> Result<Option<invitations::Invitation>, Error> {
        let url = format!("{}invitations/{email}", account.server);
        let response = ask(http::Method::Get, url, None)?;
        Ok((response.status == 200).then(|| invitations::Invitation {
            data: response.body,
            aliases: vec!["Alias@example.com".to_owned()],
            served: (email == "served").then_some(invitations::Served {
                answer: None,
                news: invitations::News::Changed,
            }),
        }))
    }
}

impl exports::dockpost::provider::mail_answers::Guest for Test {
    fn send(
        account: Account,
        email: String,
        answer: invitations::Answer,
        message: store::Outgoing,
        reply: String,
    ) -> Result<(), Error> {
        let address = |a: &store::Address| a.email.clone();
        let from = message.from.as_ref().map(address).unwrap_or_default();
        let to: Vec<String> = message.to.iter().map(address).collect();
        let (id, to) = (message.message_id, to.join(","));
        let body = format!(
            "{email} {answer:?}\n{id}\n{from} > {to}\n{}\n{reply}",
            message.subject
        );
        let url = format!("{}answers", account.server);
        ask(http::Method::Post, url, Some(body)).map(drop)
    }
}

impl exports::dockpost::provider::mail_meetings::Guest for Test {
    fn send(account: Account, message: store::Outgoing, calendar: String) -> Result<(), Error> {
        let to: Vec<String> = message.to.iter().map(|a| a.email.clone()).collect();
        let body = format!("{} > {}\n{calendar}", message.subject, to.join(","));
        let url = format!("{}meetings", account.server);
        ask(http::Method::Post, url, Some(body)).map(drop)
    }
}

const OBJECTS: &str = "CREATE TABLE IF NOT EXISTS object (uid TEXT PRIMARY KEY, data TEXT)";

impl objects::Guest for Test {
    fn get(_: calendar::Account, uid: String) -> Result<Option<String>, calendar::Error> {
        execute(OBJECTS, &[])?;
        let uid = [database::Value::Text(uid)];
        let rows = query("SELECT data FROM object WHERE uid = ?1", &uid)?;
        Ok(rows.rows.first().map(|row| text(&row[0])))
    }

    fn put(
        _: calendar::Account,
        calendar: String,
        uid: String,
        data: String,
    ) -> Result<(), calendar::Error> {
        execute(OBJECTS, &[])?;
        if uid == "refused" || calendar != "personal" {
            return Err(calendar::Error::Failed("refused".to_owned()));
        }
        let row = [database::Value::Text(uid), database::Value::Text(data)];
        execute("INSERT OR REPLACE INTO object VALUES (?1, ?2)", &row)
    }

    fn remove(_: calendar::Account, uid: String) -> Result<(), calendar::Error> {
        execute(OBJECTS, &[])?;
        let uid = [database::Value::Text(uid)];
        execute("DELETE FROM object WHERE uid = ?1", &uid)
    }
}

impl exports::dockpost::provider::mail_html::Guest for Test {
    fn save_draft(_: Account, _: store::Outgoing, html: String) -> Result<String, Error> {
        Ok(format!("html:{html}"))
    }

    fn submit(_: Account, _: store::Outgoing, _: String) -> Result<(), Error> {
        Ok(())
    }
}

impl exports::dockpost::provider::mail_attachments::Guest for Test {
    fn attachments(account: Account, email: String) -> Result<Vec<Attachment>, Error> {
        let url = match email.as_str() {
            _ if account.server.starts_with("imap") => String::new(),
            "elsewhere" => "https://elsewhere.example/report.pdf".to_owned(),
            _ => format!("{}/files/{email}", account.server.trim_end_matches('/')),
        };
        let mut attachments = vec![Attachment {
            id: "1".to_owned(),
            name: Some("report.pdf".to_owned()),
            media_type: "application/pdf".to_owned(),
            size: 4,
            url,
        }];
        attachments.extend((email == "pictured").then(|| logo(&account)));
        Ok(attachments)
    }
}

fn logo(account: &Account) -> Attachment {
    Attachment {
        id: "2".to_owned(),
        name: Some("logo.png".to_owned()),
        media_type: "image/png".to_owned(),
        size: 3,
        url: format!("{}/files/logo", account.server.trim_end_matches('/')),
    }
}

impl exports::dockpost::provider::mail_embedded::Guest for Test {
    fn images(
        account: Account,
        email: String,
    ) -> Result<Vec<exports::dockpost::provider::mail_embedded::Image>, Error> {
        let image = || exports::dockpost::provider::mail_embedded::Image {
            content_id: "logo@example.com".to_owned(),
            file: logo(&account),
        };
        Ok((email == "pictured").then(image).into_iter().collect())
    }
}

/// The server only answers; a folder called `renumbered` gets a new ID when it moves.
impl exports::dockpost::provider::mail_folders::Guest for Test {
    fn create(_: Account, name: String, _: Option<String>) -> Result<String, Error> {
        Ok(format!("id-{name}"))
    }

    fn rename(_: Account, _: String, _: String) -> Result<(), Error> {
        Ok(())
    }

    fn reparent(_: Account, mailbox: String, _: Option<String>) -> Result<String, Error> {
        Ok(if mailbox == "renumbered" {
            "other".to_owned()
        } else {
            mailbox
        })
    }

    fn remove(_: Account, _: String) -> Result<(), Error> {
        Ok(())
    }
}

/// Holds one rule for ever, and refuses to save any but that one.
impl exports::dockpost::provider::mail_rules::Guest for Test {
    fn all(_: Account) -> Result<Rules, Error> {
        Ok(Rules {
            rules: vec![Rule {
                id: "1".to_owned(),
                enabled: true,
                from: vec!["news@example.com".to_owned()],
                to: Vec::new(),
                subject: Vec::new(),
                move_to: Some("news".to_owned()),
                mark_seen: false,
            }],
            others: true,
        })
    }

    fn save(_: Account, rule: Rule) -> Result<(), Error> {
        match (rule.id.as_str(), rule.from.as_slice()) {
            ("1", [from]) if from == "news@example.com" => Ok(()),
            _ => Err(Error::Failed(format!("{rule:?}"))),
        }
    }

    fn remove(_: Account, _: String) -> Result<(), Error> {
        Ok(())
    }
}

impl exports::dockpost::provider::mail_recipients::Guest for Test {
    fn recipients(
        _: Account,
        email: String,
    ) -> Result<Option<exports::dockpost::provider::mail_recipients::Addressees>, Error> {
        let address = |email: &str| store::Address {
            name: None,
            email: email.to_owned(),
        };
        Ok((email != "gone").then(
            || exports::dockpost::provider::mail_recipients::Addressees {
                to: vec![address("to@example.com")],
                cc: vec![address("cc@example.com")],
                bcc: Vec::new(),
                reply_to: vec![address("answers@example.com")],
            },
        ))
    }
}

impl exports::dockpost::provider::mail_headers::Guest for Test {
    fn headers(
        _: Account,
        email: String,
        names: Vec<String>,
    ) -> Result<Vec<(String, String)>, Error> {
        let list = match email.as_str() {
            "list" => " <https://lists.example.com/u?id=1>",
            "page" => " <http://lists.example.com/u?id=1>",
            "address" => " <mailto:leave@example.com?subject=leave>",
            "pictured" => {
                let asked = names.iter().any(|n| n.eq_ignore_ascii_case("in-reply-to"));
                let answers = ("In-Reply-To".to_owned(), " <first@example.com>".to_owned());
                return Ok(asked.then_some(answers).into_iter().collect());
            }
            _ => return Ok(Vec::new()),
        };
        let all = [
            ("list-unsubscribe", list),
            ("List-Unsubscribe-Post", " List-Unsubscribe=One-Click"),
        ];
        Ok(all
            .into_iter()
            .filter(|(name, _)| names.iter().any(|n| n.eq_ignore_ascii_case(name)))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect())
    }
}

impl exports::dockpost::provider::mail_headers_many::Guest for Test {
    fn headers(
        account: Account,
        emails: Vec<String>,
        names: Vec<String>,
    ) -> Result<Vec<(String, Vec<(String, String)>)>, Error> {
        let one = |email: String| {
            let headers = <Test as exports::dockpost::provider::mail_headers::Guest>::headers(
                account.clone(),
                email.clone(),
                names.clone(),
            )?;
            Ok((email, headers))
        };
        emails.into_iter().map(one).collect()
    }
}

/// Runs a statement once the contacts' table exists.
fn contacts_query(
    sql: &str,
    params: &[database::Value],
) -> Result<Vec<Vec<database::Value>>, contacts::Error> {
    let table = "CREATE TABLE IF NOT EXISTS contact \
                 (id INTEGER PRIMARY KEY, book TEXT, name TEXT, company TEXT, email TEXT)";
    database::execute(table, &[]).map_err(contacts::Error::Failed)?;
    let rows = database::query(sql, params).map_err(contacts::Error::Failed)?;
    Ok(rows.rows)
}

impl contacts::Guest for Test {
    fn sync(_: contacts::Account, _: Option<String>) -> Result<contacts::Changes, contacts::Error> {
        let book = |id: &str, read_only: bool| contacts::AddressBook {
            id: id.to_owned(),
            name: id.to_owned(),
            is_default: !read_only,
            read_only,
        };
        let rows = contacts_query("SELECT id, book, name, company, email FROM contact", &[])?;
        let contact = |row: &Vec<database::Value>| contacts::Contact {
            id: int(&row[0]).to_string(),
            book: text(&row[1]),
            person: contacts::Person {
                name: text(&row[2]),
                given: String::new(),
                surname: String::new(),
                company: text(&row[3]),
                job_title: String::new(),
                emails: vec![contacts::Entry {
                    id: "0".to_owned(),
                    label: contacts::Label::Work,
                    value: text(&row[4]),
                }],
                phones: Vec::new(),
                addresses: Vec::new(),
                birthday: "someday".to_owned(),
                notes: String::new(),
            },
            more: false,
        };
        Ok(contacts::Changes {
            books: vec![book("personal", false), book("team", true)],
            contacts_reset: true,
            contacts: rows.iter().map(contact).collect(),
            removed_contacts: Vec::new(),
            state: None,
            more: false,
        })
    }

    fn create(
        _: contacts::Account,
        book: String,
        person: contacts::Person,
    ) -> Result<String, contacts::Error> {
        let email = person.emails.into_iter().next().map(|e| e.value);
        let values = [book, person.name, person.company, email.unwrap_or_default()];
        let rows = contacts_query(
            "INSERT INTO contact (book, name, company, email) VALUES (?1, ?2, ?3, ?4) RETURNING id",
            &values.map(database::Value::Text),
        )?;
        Ok(int(&rows[0][0]).to_string())
    }

    fn update(
        _: contacts::Account,
        contact: String,
        person: contacts::Person,
        changed: contacts::Fields,
    ) -> Result<(), contacts::Error> {
        for (field, column, value) in [
            (contacts::Fields::NAME, "name", person.name),
            (contacts::Fields::COMPANY, "company", person.company),
        ] {
            // What is not named must not be overwritten: this shows if the core names too much.
            let value = if changed.contains(field) {
                value
            } else {
                continue;
            };
            contacts_query(
                &format!("UPDATE contact SET {column} = ?1 || '!' WHERE id = ?2"),
                &[
                    database::Value::Text(value),
                    database::Value::Text(contact.clone()),
                ],
            )?;
        }
        Ok(())
    }

    fn remove(_: contacts::Account, contact: String) -> Result<(), contacts::Error> {
        contacts_query(
            "DELETE FROM contact WHERE id = ?1",
            &[database::Value::Text(contact)],
        )
        .map(drop)
    }
}

impl sending::Guest for Test {
    fn submit(
        account: Account,
        _: store::Outgoing,
        _: Option<String>,
        files: Vec<sending::File>,
        answer: Option<sending::Answer>,
    ) -> Result<sending::Step, Error> {
        if account.server.starts_with("imap") {
            let connection = connections::open("smtp").map_err(broken)?;
            let file = connections::Range {
                index: 0,
                start: 0,
                end: files[0].size + u64::from(files[0].name == "beyond"),
            };
            let parts = [
                connections::Part::Bytes(b"DATA ".to_vec()),
                connections::Part::File(file),
                connections::Part::Bytes(b"\r\n".to_vec()),
            ];
            connection.write(&parts).map_err(broken)?;
            return match connection.read(1000).map_err(broken)? {
                Some(answer) if answer.starts_with(b"250") => Ok(sending::Step::Sent),
                answer => Err(Error::Failed(format!("{answer:?}"))),
            };
        }
        let mut index = 0;
        if let Some(answer) = answer {
            if answer.status != 200 {
                return Err(Error::Failed(format!("HTTP {}", answer.status)));
            }
            index = answer.state.parse().unwrap_or(0);
        }
        let Some(file) = files.get(index) else {
            return Ok(sending::Step::Sent);
        };
        let range = sending::Range {
            index: index as u32,
            start: 0,
            end: file.size + u64::from(file.name == "beyond"),
        };
        let next = if file.name == "endless" {
            index
        } else {
            index + 1
        };
        Ok(sending::Step::Upload(sending::Upload {
            method: "POST".to_owned(),
            url: match file.name.as_str() {
                "elsewhere" => "https://elsewhere.example/upload?authtoken=t0k3n".to_owned(),
                _ => format!("{}/upload", account.server.trim_end_matches('/')),
            },
            headers: vec![("content-type".to_owned(), file.media_type.clone())],
            body: vec![
                sending::Part::Text(format!("{}|", file.name)),
                sending::Part::Bytes(range),
                sending::Part::Text("|".to_owned()),
                sending::Part::Base64(range),
            ],
            state: next.to_string(),
        }))
    }
}

fn broken(error: connections::Error) -> Error {
    match error {
        connections::Error::Unauthorized => Error::Unauthorized,
        connections::Error::NotPermitted(e) => Error::NotPermitted(e),
        connections::Error::Failed(e) => Error::Unreachable(e),
    }
}

struct Reader(Connection);

impl data::GuestReader for Reader {
    fn next(&self) -> Result<Vec<u8>, Error> {
        let bytes = self.0.read(1000).map_err(broken)?;
        bytes.ok_or_else(|| Error::Unreachable("the server went quiet".to_owned()))
    }
}

impl data::Guest for Test {
    type Reader = Reader;

    fn open(_: Account, email: String, _: String) -> Result<data::Reader, Error> {
        let connection = connections::open("imap").map_err(broken)?;
        let ask = connections::Part::Bytes(format!("FETCH {email}\r\n").into_bytes());
        connection.write(&[ask]).map_err(broken)?;
        Ok(data::Reader::new(Reader(connection)))
    }
}

thread_local! {
    static WATCHING: std::cell::RefCell<Option<Connection>> = const { std::cell::RefCell::new(None) };
}

impl watch::Guest for Test {
    fn wait(account: Account) -> Result<News, Error> {
        // For an account that mail is read from over HTTP, a connection is a bonus.
        let bonus = !account.server.starts_with("imap");
        WATCHING.with_borrow_mut(|watching| {
            let Some(connection) = watching else {
                let connection = match connections::open("imap") {
                    Err(_) if bonus => return Ok(News::Unsupported),
                    opened => opened.map_err(broken)?,
                };
                let idle = connections::Part::Bytes(b"IDLE\r\n".to_vec());
                connection.write(&[idle]).map_err(broken)?;
                *watching = Some(connection);
                return Ok(News::Listening);
            };
            match connection.read(100).map_err(broken)? {
                None => Ok(News::Nothing),
                Some(end) if end.is_empty() => Err(Error::Unreachable("closed".to_owned())),
                Some(_) => Ok(News::Changed),
            }
        })
    }
}

impl calendar::Guest for Test {
    fn sync(
        _: calendar::Account,
        _: Option<String>,
        window: calendar::Span,
    ) -> Result<calendar::Changes, calendar::Error> {
        let rows = query(
            "SELECT id, calendar, title, start, end, step, count FROM event",
            &[],
        )?;
        let mut events = Vec::new();
        for row in rows.rows {
            let [id, calendar, title, start, end, step, count] = row.as_slice() else {
                continue;
            };
            let (id, calendar, title) = (text(id), text(calendar), text(title));
            let (start, end, step, count) = (int(start), int(end), int(step), int(count));
            for n in 0..count {
                let excluded = query(
                    "SELECT 1 FROM excluded WHERE series = ?1 AND n = ?2",
                    &[
                        database::Value::Text(id.clone()),
                        database::Value::Integer(n),
                    ],
                )?;
                let (from, to) = (start + n * step, end + n * step);
                if !excluded.rows.is_empty() || to <= window.start || from >= window.end {
                    continue;
                }
                events.push(calendar::Event {
                    id: if step == 0 {
                        id.clone()
                    } else {
                        format!("{id}/{n}")
                    },
                    calendar: calendar.clone(),
                    series: (step != 0).then(|| id.clone()),
                    title: title.clone(),
                    location: String::new(),
                    description: String::new(),
                    time: calendar::Time::Timed(calendar::Span {
                        start: from,
                        end: to,
                    }),
                    time_zone: Some("Europe/Berlin".to_owned()),
                    busy: true,
                });
            }
        }
        let calendar = |id: &str, name: &str, is_default| calendar::Calendar {
            id: id.to_owned(),
            name: name.to_owned(),
            color: Some("#3555e0".to_owned()),
            is_default,
            read_only: !is_default,
        };
        Ok(calendar::Changes {
            calendars: vec![
                calendar("personal", "Personal", true),
                calendar("holidays", "Holidays", false),
            ],
            events_reset: true,
            events,
            removed_events: Vec::new(),
            state: Some(window.start.to_string()),
            more: false,
        })
    }

    fn create(_: calendar::Account, event: calendar::Details) -> Result<String, calendar::Error> {
        let calendar::Time::Timed(span) = event.time else {
            return Err(calendar::Error::Failed("timed events only".to_owned()));
        };
        let (step, count) = match &event.recurrence {
            None => (0, 1),
            Some(r) => {
                let days = match r.frequency {
                    calendar::Frequency::Daily => 1,
                    calendar::Frequency::Weekly => 7,
                    calendar::Frequency::Monthly => 30,
                    calendar::Frequency::Yearly => 365,
                };
                (
                    days * DAY * i64::from(r.interval),
                    i64::from(r.count.unwrap_or(10)),
                )
            }
        };
        let id = format!(
            "e{}",
            int(&query("SELECT count(*) + 1 FROM event", &[])?.rows[0][0])
        );
        execute(
            "INSERT INTO event VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            &[
                database::Value::Text(id.clone()),
                database::Value::Text(event.calendar),
                database::Value::Text(event.title),
                database::Value::Integer(span.start),
                database::Value::Integer(span.end),
                database::Value::Integer(step),
                database::Value::Integer(count),
            ],
        )?;
        Ok(id)
    }

    /// Renames the event or its whole series; occurrences cannot be changed alone here.
    fn update(
        _: calendar::Account,
        event: String,
        details: calendar::Details,
        scope: calendar::Scope,
    ) -> Result<(), calendar::Error> {
        let series = event.split('/').next().unwrap_or_default().to_owned();
        if event.contains('/') && scope == calendar::Scope::Occurrence {
            return Err(calendar::Error::Failed("one occurrence alone".to_owned()));
        }
        execute(
            "UPDATE event SET title = ?1 WHERE id = ?2",
            &[
                database::Value::Text(details.title),
                database::Value::Text(series),
            ],
        )
    }

    fn remove(
        account: calendar::Account,
        event: String,
        scope: calendar::Scope,
    ) -> Result<(), calendar::Error> {
        match (event.split_once('/'), scope) {
            (Some((series, n)), calendar::Scope::Occurrence) => execute(
                "INSERT INTO excluded VALUES (?1, ?2)",
                &[
                    database::Value::Text(series.to_owned()),
                    database::Value::Integer(n.parse().unwrap_or(-1)),
                ],
            ),
            (found, _) => {
                let id = found.map_or(event.as_str(), |(s, _)| s).to_owned();
                <Test as objects::Guest>::remove(account, id.clone())?;
                execute(
                    "DELETE FROM event WHERE id = ?1",
                    &[database::Value::Text(id)],
                )
            }
        }
    }
}

/// Every occurrence has its series' reminders.
impl reminders::Guest for Test {
    fn sync(
        account: calendar::Account,
        state: Option<String>,
        window: calendar::Span,
    ) -> Result<reminders::Synced, calendar::Error> {
        let changes = <Test as calendar::Guest>::sync(account, state, window)?;
        let mut all = Vec::new();
        for event in &changes.events {
            let found = query(
                "SELECT minutes FROM reminder WHERE event = ?1",
                &[database::Value::Text(series(&event.id).to_owned())],
            )?;
            all.push(reminders::Reminders {
                event: event.id.clone(),
                minutes: found.rows.iter().map(|row| int(&row[0]) as u32).collect(),
            });
        }
        Ok(reminders::Synced {
            changes,
            reminders: all,
        })
    }

    fn create(
        account: calendar::Account,
        event: calendar::Details,
        minutes: Option<Vec<u32>>,
    ) -> Result<String, calendar::Error> {
        let id = <Test as calendar::Guest>::create(account, event)?;
        remind(&id, &minutes.unwrap_or_default())?;
        Ok(id)
    }

    fn update(
        account: calendar::Account,
        event: String,
        details: calendar::Details,
        minutes: Option<Vec<u32>>,
        scope: calendar::Scope,
    ) -> Result<(), calendar::Error> {
        <Test as calendar::Guest>::update(account, event.clone(), details, scope)?;
        minutes.map_or(Ok(()), |minutes| remind(series(&event), &minutes))
    }
}

/// The object of an event with guests, who keep their answers in it.
fn object(id: &str, title: &str, invited: &guests::Invited, before: &str) -> String {
    let guest = |p: &guests::Person| {
        let end = format!(":mailto:{}", p.email);
        let known = before.lines().find(|l| l.ends_with(&end));
        known.map_or_else(
            || format!("ATTENDEE;PARTSTAT=NEEDS-ACTION;SCHEDULE-AGENT=CLIENT{end}"),
            str::to_owned,
        )
    };
    let guests: Vec<String> = invited.guests.iter().map(guest).collect();
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{id}\r\nSUMMARY:{title}\r\n\
         DTSTART:20270104T120000Z\r\nORGANIZER:mailto:{}\r\n{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        invited.organizer.email,
        guests.join("\r\n")
    )
}

fn held(account: &calendar::Account, event: &str) -> Result<Option<String>, calendar::Error> {
    let data = <Test as objects::Guest>::get(account.clone(), series(event).to_owned())?;
    // Long lines come folded.
    Ok(data.map(|data| data.replace("\r\n ", "")))
}

fn meeting(event: &str, data: &str) -> guests::Meeting {
    let address = |line: &str| line.rsplit_once("mailto:").map(|(_, a)| a.to_owned());
    let person = |line: &str| address(line).map(|email| guests::Person { name: None, email });
    let lines = |name: &'static str| data.lines().filter(move |l| l.starts_with(name));
    let guest = |line: &str| {
        let response = match line {
            l if l.contains("=ACCEPTED") => guests::Response::Accepted,
            l if l.contains("=DECLINED") => guests::Response::Declined,
            _ => guests::Response::None,
        };
        person(line).map(|person| guests::Attendee { person, response })
    };
    let organizer = lines("ORGANIZER").find_map(person);
    guests::Meeting {
        event: event.to_owned(),
        mine: organizer
            .as_ref()
            .is_some_and(|o| o.email == "jane@example.com"),
        organizer,
        guests: lines("ATTENDEE").filter_map(guest).collect(),
    }
}

impl guests::Guest for Test {
    fn sync(
        account: calendar::Account,
        state: Option<String>,
        window: calendar::Span,
    ) -> Result<guests::Synced, calendar::Error> {
        let synced = <Test as reminders::Guest>::sync(account.clone(), state, window)?;
        let mut meetings = Vec::new();
        for event in &synced.changes.events {
            if let Some(data) = held(&account, &event.id)? {
                meetings.push(meeting(&event.id, &data));
            }
        }
        Ok(guests::Synced {
            changes: synced.changes,
            reminders: synced.reminders,
            meetings,
            invites: account.remote_id == "invites",
        })
    }

    fn create(
        account: calendar::Account,
        event: calendar::Details,
        minutes: Option<Vec<u32>>,
        invited: Option<guests::Invited>,
    ) -> Result<String, calendar::Error> {
        let (title, calendar) = (event.title.clone(), event.calendar.clone());
        let id = <Test as reminders::Guest>::create(account.clone(), event, minutes)?;
        if let Some(invited) = invited {
            let data = object(&id, &title, &invited, "");
            <Test as objects::Guest>::put(account, calendar, id.clone(), data)?;
        }
        Ok(id)
    }

    fn update(
        account: calendar::Account,
        event: String,
        details: calendar::Details,
        minutes: Option<Vec<u32>>,
        invited: Option<guests::Invited>,
        scope: calendar::Scope,
    ) -> Result<(), calendar::Error> {
        let (id, title) = (series(&event).to_owned(), details.title.clone());
        let calendar = details.calendar.clone();
        <Test as reminders::Guest>::update(account.clone(), event, details, minutes, scope)?;
        let before = held(&account, &id)?.unwrap_or_default();
        let data = match invited {
            Some(invited) => object(&id, &title, &invited, &before),
            None if before.is_empty() => return Ok(()),
            None => {
                let lines = before
                    .lines()
                    .map(|line| match line.starts_with("SUMMARY:") {
                        true => format!("SUMMARY:{title}\r\n"),
                        false => format!("{line}\r\n"),
                    });
                lines.collect()
            }
        };
        <Test as objects::Guest>::put(account, calendar, id, data)
    }

    fn object(
        account: calendar::Account,
        event: String,
    ) -> Result<Option<String>, calendar::Error> {
        held(&account, &event)
    }
}

fn series(event: &str) -> &str {
    event.split('/').next().unwrap_or_default()
}

fn remind(event: &str, minutes: &[u32]) -> Result<(), calendar::Error> {
    let event = database::Value::Text(event.to_owned());
    execute(
        "DELETE FROM reminder WHERE event = ?1",
        std::slice::from_ref(&event),
    )?;
    for minutes in minutes {
        let minutes = database::Value::Integer(i64::from(*minutes));
        execute(
            "INSERT INTO reminder VALUES (?1, ?2)",
            &[event.clone(), minutes],
        )?;
    }
    Ok(())
}

/// Runs a statement once the calendar's tables exist.
fn execute(sql: &str, params: &[database::Value]) -> Result<(), calendar::Error> {
    query("SELECT 1", &[])?;
    database::execute(sql, params)
        .map(drop)
        .map_err(calendar::Error::Failed)
}

fn query(sql: &str, params: &[database::Value]) -> Result<database::Rows, calendar::Error> {
    for table in [
        "CREATE TABLE IF NOT EXISTS event \
         (id TEXT, calendar TEXT, title TEXT, start INTEGER, end INTEGER, step INTEGER, count INTEGER)",
        "CREATE TABLE IF NOT EXISTS excluded (series TEXT, n INTEGER)",
        "CREATE TABLE IF NOT EXISTS reminder (event TEXT, minutes INTEGER)",
    ] {
        database::execute(table, &[]).map_err(calendar::Error::Failed)?;
    }
    database::query(sql, params).map_err(calendar::Error::Failed)
}

fn text(value: &database::Value) -> String {
    match value {
        database::Value::Text(text) => text.clone(),
        _ => String::new(),
    }
}

fn int(value: &database::Value) -> i64 {
    match value {
        database::Value::Integer(n) => *n,
        _ => 0,
    }
}

export!(Test);
