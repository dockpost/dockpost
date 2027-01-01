//! The IMAP provider against real servers. Build it in `dockpost/dockimap` with `scripts/dist.sh`,
//! start the servers with `scripts/stalwart-test-server.sh`, `scripts/dovecot-test-server.sh` and
//! `scripts/radicale-test-server.sh`, then run `DOCKPOST_IMAP_DIST=<its dist folder> cargo test -p dockpost-core --test imap -- --ignored \
//! --test-threads 3`: Stalwart takes five connections for sending at once.

mod common;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use common::{Client, MAIL};
use dockpost_core::{Secret, Synced};
use dockpost_model::TimeZone;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};

const PASSWORD: &str = "dockpost-test";

#[derive(Clone, Copy, PartialEq)]
enum Server {
    Stalwart,
    Dovecot,
    /// Knows hardly any extension, and keeps all folders inside the inbox.
    Old,
}

impl Server {
    fn port(self) -> u16 {
        match self {
            Self::Stalwart => 1143,
            Self::Dovecot => 2143,
            Self::Old => 3143,
        }
    }

    /// Dovecot lets anyone in, so each test has a mailbox of its own there.
    fn user(self, test: &str) -> String {
        match self {
            Self::Stalwart => "jane@example.com".to_owned(),
            _ => format!("{test}-{}@example.com", stamp()),
        }
    }
}

fn stamp() -> u128 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap().as_millis()
}

async fn connect(server: Server, test: &str) -> (Client, Raw) {
    let core = common::imap_core();
    let user = server.user(test);
    let smtp = match server {
        Server::Stalwart => 1587,
        _ => deliver(server, user.clone()).await,
    };
    let imap = format!("imap://localhost:{}", server.port());
    let smtp = format!("smtp://localhost:{smtp}");
    let servers = [("imap", imap.as_str()), ("smtp", smtp.as_str())];
    let account = core
        .add_account_with_servers(
            "dockpost.imap",
            &servers,
            &user,
            &user,
            Secret::new(PASSWORD),
        )
        .await
        .expect("sign-in");
    assert_eq!(account.name, user);
    let raw = Raw::open(server, &user).await;
    (Client::new(core, account.id.0, &user, MAIL), raw)
}

/// A mail server for sending that puts every message into the user's inbox, as Dovecot sends none.
async fn deliver(server: Server, user: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let user = user.clone();
            tokio::spawn(async move { smtp(stream, server, &user).await });
        }
    });
    port
}

/// In the subject of messages that are taken, but whose sender never hears of it.
const LOST: &str = "Lost";

async fn smtp(stream: TcpStream, server: Server, user: &str) {
    let mut stream = BufReader::new(stream);
    stream.write_all(b"220 test\r\n").await.unwrap();
    let mut line = Vec::new();
    while stream.read_until(b'\n', &mut line).await.unwrap_or(0) > 0 {
        let command = String::from_utf8_lossy(&line).to_ascii_uppercase();
        let answer = match command.split_whitespace().next().unwrap() {
            "EHLO" => "250-test\r\n250 AUTH PLAIN",
            "AUTH" => "235 in",
            "DATA" => {
                stream.write_all(b"354 go\r\n").await.unwrap();
                let mut message = Vec::new();
                loop {
                    line.clear();
                    stream.read_until(b'\n', &mut line).await.unwrap();
                    assert!(line.ends_with(b"\r\n") && line.len() <= 1000, "{line:?}");
                    if line == b".\r\n" {
                        break;
                    }
                    message.extend(line.strip_prefix(b".").unwrap_or(&line));
                }
                let mut inbox = Raw::open(server, user).await;
                inbox.append("INBOX", "", None, &message).await;
                if message.windows(LOST.len()).any(|w| w == LOST.as_bytes()) {
                    return;
                }
                "250 taken"
            }
            _ => "250 fine",
        };
        stream
            .write_all(format!("{answer}\r\n").as_bytes())
            .await
            .unwrap();
        line.clear();
    }
}

/// Another client of the same mailbox, which speaks IMAP by hand.
struct Raw(BufReader<TcpStream>);

impl Raw {
    async fn open(server: Server, user: &str) -> Self {
        let address = ("127.0.0.1", server.port());
        let mut raw = Self(BufReader::new(TcpStream::connect(address).await.unwrap()));
        raw.0.read_line(&mut String::new()).await.unwrap();
        let login = format!("\0{user}\0{PASSWORD}");
        let login = base64::engine::general_purpose::STANDARD.encode(login);
        raw.0.write_all(b"a AUTHENTICATE PLAIN\r\n").await.unwrap();
        raw.0.read_line(&mut String::new()).await.unwrap();
        raw.run(&login).await;
        raw
    }

    /// Sends a line and returns what the server says up to the end of the command `a`.
    async fn run(&mut self, line: &str) -> String {
        self.0.write_all(line.as_bytes()).await.unwrap();
        self.0.write_all(b"\r\n").await.unwrap();
        let mut said = String::new();
        loop {
            let mut line = Vec::new();
            self.0.read_until(b'\n', &mut line).await.unwrap();
            let line = String::from_utf8_lossy(&line).into_owned();
            said.push_str(&line);
            if line.starts_with("a ") || line.is_empty() {
                assert!(line.starts_with("a OK"), "{said}");
                return said;
            }
        }
    }

    async fn call(&mut self, command: &str) -> String {
        self.run(&format!("a {command}")).await
    }

    async fn append(&mut self, folder: &str, flags: &str, date: Option<&str>, message: &[u8]) {
        let date = date.map(|d| format!("\"{d}\" ")).unwrap_or_default();
        let size = message.len();
        let line = format!("a APPEND \"{folder}\" ({flags}) {date}{{{size}+}}\r\n");
        self.0.write_all(line.as_bytes()).await.unwrap();
        self.0.write_all(message).await.unwrap();
        self.run("").await;
    }

    async fn uid(&mut self, folder: &str, subject: &str) -> String {
        self.call(&format!("SELECT \"{folder}\"")).await;
        let found = self
            .call(&format!("UID SEARCH SUBJECT \"{subject}\""))
            .await;
        let line = found.lines().find(|l| l.starts_with("* SEARCH")).unwrap();
        line.split(' ').next_back().unwrap().to_owned()
    }
}

fn message(id: &str, subject: &str, text: &str) -> Vec<u8> {
    format!(
        "From: \"Zoë\" <zoe@example.org>\r\nTo: jane@example.com\r\nSubject: {subject}\r\n\
         Message-ID: <{id}@example.org>\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n"
    )
    .into_bytes()
}

async fn all(client: &Client, mailbox: &str) -> Vec<Value> {
    let mut out = Vec::new();
    loop {
        let params = json!({ "mailbox": mailbox, "offset": out.len(), "limit": 200 });
        let page = client.call("mail.emails", params).await;
        let page = page.as_array().unwrap();
        if page.is_empty() {
            return out;
        }
        out.extend(page.iter().cloned());
    }
}

fn named<'a>(emails: &'a [Value], subject: &str) -> Vec<&'a Value> {
    emails.iter().filter(|e| e["subject"] == subject).collect()
}

/// What other clients do shows up, and emails keep their identity on the way.
async fn follows_other_clients(server: Server) {
    let (client, mut raw) = connect(server, "others").await;
    let stamp = stamp();
    let prefix = if server == Server::Old { "INBOX/" } else { "" };
    let other = format!("{prefix}Projects {stamp}");
    raw.call(&format!("CREATE \"{other}\"")).await;
    let subject = |i: usize| format!("Note{i} {stamp}");
    for i in 0..4 {
        let id = format!("{i}-{stamp}");
        let text = "Grüße from the first line\r\n.\r\nand more";
        raw.append("INBOX", "", None, &message(&id, &subject(i), text))
            .await;
    }
    client.sync().await;
    let inbox = client.folder("inbox").await;
    let before = all(&client, &inbox).await;
    let id = |i: usize| named(&before, &subject(i))[0]["id"].clone();
    let shown = &named(&before, &subject(0))[0];
    assert_eq!(shown["from"][0]["name"], "Zoë", "{shown}");
    let preview = shown["preview"].as_str().unwrap();
    assert!(preview.starts_with("Grüße from the first line"), "{shown}");
    assert_eq!(shown["flags"]["seen"], false);

    // Moved, read and deleted elsewhere.
    let moved = raw.uid("INBOX", &subject(0)).await;
    raw.call(&format!("UID COPY {moved} \"{other}\"")).await;
    let read = raw.uid("INBOX", &subject(1)).await;
    let gone = raw.uid("INBOX", &subject(2)).await;
    raw.call(&format!("UID STORE {read} +FLAGS (\\Seen \\Flagged)"))
        .await;
    raw.call(&format!("UID STORE {moved},{gone} +FLAGS (\\Deleted)"))
        .await;
    raw.call(&format!("UID EXPUNGE {moved}")).await;
    // The other one stays marked: that counts as gone too.
    client.sync().await;

    let after = all(&client, &inbox).await;
    assert!(named(&after, &subject(0)).is_empty(), "{after:?}");
    assert!(named(&after, &subject(2)).is_empty(), "{after:?}");
    let read = named(&after, &subject(1))[0];
    assert_eq!(read["id"], id(1));
    assert_eq!(read["flags"]["seen"], true, "{read}");
    assert_eq!(read["flags"]["flagged"], true, "{read}");
    let folders = client.call("mail.mailboxes", json!({})).await;
    let folders = folders.as_array().unwrap().clone();
    let name = format!("Projects {stamp}");
    let folder = folders.iter().find(|f| f["name"] == name.as_str());
    let folder = folder.unwrap_or_else(|| panic!("{folders:?}"));
    assert_eq!(folder["parent"], Value::Null, "{folder}");
    let there = all(&client, folder["id"].as_str().unwrap()).await;
    assert_eq!(there.len(), 1, "{there:?}");
    assert_eq!(there[0]["id"], id(0), "the moved email is the same one");

    // Once every email taken in so far has changed, older ones still count as not yet told.
    raw.call("SELECT INBOX").await;
    raw.call("UID STORE 1:* +FLAGS (\\Flagged)").await;
    client.sync().await;

    // Another folder of the same name counts its messages from one again.
    raw.call(&format!("DELETE \"{other}\"")).await;
    raw.call(&format!("CREATE \"{other}\"")).await;
    let id = format!("again-{stamp}");
    raw.append(&other, "", None, &message(&id, "Again", "x"))
        .await;
    client.sync().await;
    let folders = client.call("mail.mailboxes", json!({})).await;
    let mut folders = folders.as_array().unwrap().iter();
    let folder = folders.find(|f| f["name"] == name.as_str()).unwrap();
    let there = all(&client, folder["id"].as_str().unwrap()).await;
    assert_eq!(there.len(), 1, "{there:?}");
    assert_eq!(there[0]["subject"], "Again");

    // Nothing happened, so nothing is told, and nothing is lost.
    // Other tests may use the same inbox, so only this one's emails count.
    client.sync().await;
    let last = all(&client, &inbox).await;
    for i in [1, 3] {
        assert_eq!(named(&last, &subject(i)).len(), 1, "{last:?}");
    }
    assert!(named(&last, &subject(0)).is_empty() && named(&last, &subject(2)).is_empty());
}

/// A mailbox with more mail than fits into one round, newest first.
async fn takes_in_a_large_mailbox(server: Server) {
    const COUNT: usize = 1234;
    let (client, mut raw) = connect(server, "large").await;
    let stamp = stamp();
    let prefix = if server == Server::Old { "INBOX/" } else { "" };
    let folder = format!("{prefix}Large {stamp}");
    raw.call(&format!("CREATE \"{folder}\"")).await;
    let mut line = Vec::new();
    for i in 0..COUNT {
        let text = if i == 7 {
            "the needle Heuhaufenübung"
        } else {
            "hay"
        };
        let message = message(&format!("l{i}-{stamp}"), &format!("Large{i}"), text);
        let (day, minute, hour) = (i / 100 + 1, i % 60, i % 100 / 60);
        let date = format!("{day:02}-Jan-2025 {hour:02}:{minute:02}:00 +0000");
        let size = message.len();
        line.extend(
            format!("a{i} APPEND \"{folder}\" (\\Seen) \"{date}\" {{{size}+}}\r\n").into_bytes(),
        );
        line.extend(message);
        line.extend(b"\r\n");
    }
    // At once: one by one takes long.
    let (mut reader, mut writer) = raw.0.into_inner().into_split();
    let writing = tokio::spawn(async move {
        writer.write_all(&line).await.unwrap();
        writer
    });
    let last = format!("a{} OK", COUNT - 1);
    let mut said = String::new();
    while !said.contains(&last) {
        let mut chunk = vec![0; 64 << 10];
        let read = reader.read(&mut chunk).await.unwrap();
        assert!(read > 0, "{said}");
        said.push_str(&String::from_utf8_lossy(&chunk[..read]));
    }
    drop(writing.await.unwrap());

    // Before the first sync is through, the server is searched.
    let started = std::time::Instant::now();
    client.sync().await;
    println!("{COUNT} emails took {:?}", started.elapsed());
    let folders = client.call("mail.mailboxes", json!({})).await;
    let name = format!("Large {stamp}");
    let folder = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name.as_str());
    let id = folder.unwrap()["id"].as_str().unwrap();
    let emails = all(&client, id).await;
    assert_eq!(emails.len(), COUNT);
    let subjects: std::collections::HashSet<_> =
        emails.iter().map(|e| e["subject"].to_string()).collect();
    assert_eq!(subjects.len(), COUNT, "none twice");
    assert_eq!(emails[0]["subject"], format!("Large{}", COUNT - 1));

    let account = dockpost_model::AccountId(client.account.clone());
    let zone = TimeZone::UTC;
    let found = client
        .core
        .search_server(&account, "needle heuhaufenübung", false, &zone);
    let found = serde_json::to_value(found.await.unwrap()).unwrap();
    let hits = found["emails"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|h| h["email"]["id"] == emails[COUNT - 1 - 7]["id"]),
        "{found}"
    );
}

/// Folders are made, renamed with those inside, and removed, and their mail stays the same.
async fn arranges_folders(server: Server) {
    let (client, mut raw) = connect(server, "folders").await;
    let stamp = stamp();
    let subject = format!("Filed {stamp}");
    raw.append(
        "INBOX",
        "",
        None,
        &message(&format!("f{stamp}"), &subject, "x"),
    )
    .await;
    client.sync().await;
    let inbox = client.folder("inbox").await;
    let email = client.arrival(&inbox, &subject).await;

    let name = format!("Bücher & mehr {stamp}");
    let outer = client
        .call("mail.createFolder", json!({ "name": name }))
        .await;
    let outer = outer["id"].as_str().unwrap().to_owned();
    let params = json!({ "name": "Inner", "parent": outer });
    let inner = client.call("mail.createFolder", params).await;
    let inner = inner["id"].as_str().unwrap().to_owned();
    let params = json!({ "email": email["id"], "mailboxes": [inner] });
    client.call("mail.update", params).await;
    client.sync().await;
    let filed = all(&client, &inner).await;
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert_eq!(filed[0]["id"], email["id"]);

    let renamed = format!("Umbenannt {stamp}");
    let params = json!({ "mailbox": outer, "name": renamed });
    client.call("mail.updateFolder", params).await;
    client.sync().await;
    let folders = client.call("mail.mailboxes", json!({})).await;
    let find = |id: &str| {
        let folder = folders.as_array().unwrap().iter().find(|f| f["id"] == id);
        folder.unwrap_or_else(|| panic!("{folders}")).clone()
    };
    assert_eq!(find(&outer)["name"], renamed);
    assert_eq!(find(&inner)["parent"], outer.as_str());
    assert_eq!(all(&client, &inner).await[0]["id"], email["id"]);

    client
        .call("mail.removeFolder", json!({ "mailbox": outer }))
        .await;
    client.sync().await;
    let folders = client.call("mail.mailboxes", json!({})).await;
    let trash = client.folder("trash").await;
    let removed = folders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == outer.as_str());
    assert_eq!(removed.expect("in the trash")["parent"], trash.as_str());
}

/// New mail is there without asking for it.
async fn hears_of_new_mail(server: Server) {
    let (client, mut raw) = connect(server, "news").await;
    let id = dockpost_model::AccountId(client.account.clone());
    let subject = format!("News {}", stamp());
    let (synced, mut syncs) = tokio::sync::mpsc::unbounded_channel();
    let mut on_sync = move |result: Result<Synced, &dockpost_core::Error>| {
        let mail = matches!(result.expect("a sync"), Synced::Mail);
        if mail {
            let _ = synced.send(());
        }
    };
    let look = async {
        // One to begin with, and one once the server listens.
        syncs.recv().await;
        syncs.recv().await;
        raw.append(
            "INBOX",
            "",
            None,
            &message(&subject.replace(' ', "-"), &subject, "x"),
        )
        .await;
        let sent = std::time::Instant::now();
        loop {
            syncs.recv().await;
            let inbox = client.folder("inbox").await;
            if !named(&all(&client, &inbox).await, &subject).is_empty() {
                return sent.elapsed();
            }
        }
    };
    let took = tokio::select! {
        error = client.core.watch(&id, &mut on_sync) => panic!("{error}"),
        took = tokio::time::timeout(Duration::from_secs(30), look) => took.expect("news"),
    };
    println!("the news took {took:?}");
}

/// Whether a message went out is unknown if the connection breaks: it is never sent twice on its
/// own.
async fn never_sends_twice(server: Server) {
    let (client, _) = connect(server, "lost").await;
    client.sync().await;
    let inbox = client.folder("inbox").await;
    let subject = format!("{LOST} {}", stamp());
    let message = json!({ "to": [{ "email": client.user }], "subject": subject, "text": "x" });
    let draft = client
        .call("mail.saveDraft", json!({ "message": message }))
        .await;
    client
        .call("mail.send", json!({ "draft": draft["id"] }))
        .await;
    for _ in 0..3 {
        client.sync().await;
    }
    let outbox = client.call("mail.outbox", json!({})).await;
    assert_eq!(named(&all(&client, &inbox).await, &subject).len(), 1);
    assert_eq!(outbox.as_array().unwrap().len(), 1, "{outbox}");
    assert!(
        outbox[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("may have arrived"),
        "{outbox}"
    );
}

#[tokio::test]
#[ignore = "needs mail servers"]
async fn dovecot_never_sends_twice() {
    never_sends_twice(Server::Dovecot).await;
}

macro_rules! servers {
    ($($module:ident: $server:expr),*) => {$(
        mod $module {
            use super::*;

            #[tokio::test]
            #[ignore = "needs mail servers"]
            async fn reads_writes_and_sends() {
                common::reads_writes_and_sends(connect($server, "mail").await.0).await;
            }

            #[tokio::test]
            #[ignore = "needs mail servers"]
            async fn sends_files() {
                common::sends_files(connect($server, "files").await.0).await;
            }

            #[tokio::test]
            #[ignore = "needs mail servers"]
            async fn follows_other_clients() {
                super::follows_other_clients($server).await;
            }

            #[tokio::test]
            #[ignore = "needs mail servers"]
            async fn takes_in_a_large_mailbox() {
                super::takes_in_a_large_mailbox($server).await;
            }

            #[tokio::test]
            #[ignore = "needs mail servers"]
            async fn arranges_folders() {
                super::arranges_folders($server).await;
            }

            #[tokio::test]
            #[ignore = "needs mail servers"]
            async fn hears_of_new_mail() {
                super::hears_of_new_mail($server).await;
            }
        }
    )*};
}

servers!(stalwart: Server::Stalwart, dovecot: Server::Dovecot, old: Server::Old);

/// Servers for calendars, tasks and contacts, as their URL and user.
const DAV: [(&str, &str); 2] = [
    ("http://localhost:8080", "jane@example.com"),
    ("http://localhost:5232", "jane"),
];

/// An account without mail.
async fn dav((url, user): (&str, &str), permissions: &str) -> Client {
    let core = common::imap_core();
    let servers = [("caldav", url), ("carddav", url)];
    let password = Secret::new(PASSWORD);
    let account = core
        .add_account_with_servers("dockpost.imap", &servers, user, user, password)
        .await
        .expect("sign-in");
    let contracts: Vec<_> = account.contracts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        contracts,
        ["calendar.store", "tasks.store", "contacts.store"]
    );
    Client::new(core, account.id.0, user, permissions)
}

#[tokio::test]
#[ignore = "needs DAV servers"]
async fn dav_keeps_a_calendar() {
    for server in DAV {
        common::keeps_a_calendar(dav(server, common::CALENDAR).await).await;
    }
}

#[tokio::test]
#[ignore = "needs DAV servers"]
async fn dav_keeps_tasks() {
    for server in DAV {
        common::keeps_tasks(dav(server, r#"["tasks:read", "tasks:write"]"#).await).await;
    }
}

#[tokio::test]
#[ignore = "needs DAV servers"]
async fn dav_keeps_contacts() {
    for server in DAV {
        common::keeps_contacts(dav(server, r#"["contacts:read", "contacts:write"]"#).await).await;
    }
}

/// The keychain keeps one account per mail server and user: these take turns with theirs.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// An account with its mail at Stalwart and its calendar there or elsewhere.
async fn with_mail(dav: &str, permissions: &str) -> Client {
    let user = DAV[0].1;
    let core = common::imap_core();
    let servers = [
        // Another name for it than in the other tests, for an account of its own.
        ("imap", "imap://127.0.0.1:1143"),
        ("smtp", "smtp://localhost:1587"),
        ("caldav", dav),
    ];
    let password = Secret::new(PASSWORD);
    let account = core
        .add_account_with_servers("dockpost.imap", &servers, user, user, password)
        .await
        .expect("sign-in");
    Client::new(core, account.id.0, user, permissions)
}

const SAM: common::Organizer = common::Organizer { server: DAV[0].0 };

#[tokio::test]
#[ignore = "needs mail and DAV servers"]
async fn answers_invitations() {
    let all = r#"["mail:read", "mail:write", "mail:send", "calendar:read"]"#;
    let _turn = TURN.lock().await;
    common::answers_invitations(with_mail(DAV[0].0, all).await, SAM).await;
}

/// The server writes to them as soon as the event is stored.
#[tokio::test]
#[ignore = "needs mail and DAV servers"]
async fn guests_are_invited_by_the_server() {
    let _turn = TURN.lock().await;
    common::invites_guests(with_mail(DAV[0].0, common::GUESTS).await, SAM).await;
}

#[tokio::test]
#[ignore = "needs mail and DAV servers"]
async fn guests_are_invited_by_mail() {
    let _turn = TURN.lock().await;
    common::invites_guests(with_mail(DAV[1].0, common::GUESTS).await, SAM).await;
}

/// What another program writes shows, and stays when Dockpost changes something else.
#[tokio::test]
#[ignore = "needs DAV servers"]
async fn dav_follows_other_clients() {
    let http = reqwest::Client::new();
    let client = dav(DAV[1], r#"["contacts:read", "contacts:write"]"#).await;
    client.sync().await;
    let uid = stamp();
    let url = format!("{}/jane/people/{uid}.vcf", DAV[1].0);
    let card = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:Sam {uid}\r\nN:{uid};Sam;;;\r\nNICKNAME:Sammy\r\nPHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgo=\r\nEND:VCARD\r\n"
    );
    let send = async |method, body: String| {
        let request = http
            .request(method, &url)
            .basic_auth("jane", Some(PASSWORD));
        let reply = request
            .header("content-type", "text/vcard")
            .body(body)
            .send();
        reply.await.unwrap().error_for_status().unwrap()
    };
    let find = async || {
        client.sync().await;
        let contacts = client.across("contacts.contacts", json!({})).await;
        let mut contacts = contacts.as_array().unwrap().iter();
        contacts.find(|c| c["surname"] == uid.to_string()).cloned()
    };

    send(reqwest::Method::PUT, card).await;
    let found = find().await.expect("the other program's contact");
    assert_eq!(found["more"], true);
    let update = json!({ "id": found["id"], "contact": { "notes": "Met in May" } });
    client.call("contacts.update", update).await;
    let text = send(reqwest::Method::GET, String::new())
        .await
        .text()
        .await
        .unwrap();
    for kept in ["NICKNAME:Sammy", "iVBORw0KGgo=", "NOTE:Met in May"] {
        assert!(text.contains(kept), "{kept} is missing in {text}");
    }
    send(reqwest::Method::DELETE, String::new()).await;
    assert!(find().await.is_none());
}

/// Mail stays usable when the servers beside it refuse the password.
#[tokio::test]
#[ignore = "needs mail servers"]
async fn mail_works_without_dav() {
    for (url, expected) in [("http://localhost:8080", 4), ("http://localhost:5232", 1)] {
        let core = common::imap_core();
        let servers = [
            ("imap", "imap://localhost:1143"),
            ("smtp", "smtp://localhost:1587"),
            ("caldav", url),
            ("carddav", url),
        ];
        let user = "sam@example.com";
        let password = Secret::new(PASSWORD);
        let account = core
            .add_account_with_servers("dockpost.imap", &servers, user, user, password)
            .await
            .expect("sign-in");
        assert_eq!(account.contracts.len(), expected, "{:?}", account.contracts);
    }
}
