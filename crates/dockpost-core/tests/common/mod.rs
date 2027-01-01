//! What the tests against real servers share.
// Each of them uses only a part of it.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dockpost_addon::{COMPONENT, Manifest, Package};
use dockpost_cache::Cache;
use dockpost_core::{Core, ReqwestTransport};
use serde_json::{Value, json};

/// For an add-on that may do all with mail.
pub const MAIL: &str = r#"["mail:read", "mail:write", "mail:send"]"#;

/// For one that may do all with calendars.
pub const CALENDAR: &str = r#"["calendar:read", "calendar:write"]"#;

/// A keychain in memory.
pub fn keychain() {
    // One for all tests: they run at once.
    static KEYCHAIN: std::sync::Once = std::sync::Once::new();
    KEYCHAIN.call_once(|| {
        keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());
    });
}

/// With the IMAP provider built in `DOCKPOST_IMAP_DIST`, and a keychain in memory.
pub fn imap_core() -> Core<ReqwestTransport> {
    keychain();
    let dist = std::env::var("DOCKPOST_IMAP_DIST").expect("DOCKPOST_IMAP_DIST");
    let dist = PathBuf::from(dist);
    let read = |name: &str| std::fs::read(dist.join(name)).expect("a built provider");
    let manifest = String::from_utf8(read("addon.toml")).unwrap();
    let package = Package {
        manifest: Manifest::parse(&manifest).unwrap(),
        files: BTreeMap::from([(COMPONENT.to_owned(), read(COMPONENT))]),
        signed: false,
    };
    let http = ReqwestTransport::new().unwrap();
    let core = Core::new(Cache::open_in_memory().unwrap(), http);
    core.install_provider(&package).unwrap();
    core
}

pub struct Client {
    pub core: Core<ReqwestTransport>,
    pub view: Manifest,
    pub account: String,
    /// The address it writes to: its own.
    pub user: String,
}

impl Client {
    pub fn new(
        core: Core<ReqwestTransport>,
        account: String,
        user: &str,
        permissions: &str,
    ) -> Self {
        let view = Manifest::parse(&format!(
            "id = \"org.example.test\"\nversion = \"0.1.0\"\npermissions = {permissions}"
        ))
        .unwrap();
        Self {
            core,
            view,
            account,
            user: user.to_owned(),
        }
    }

    pub async fn call(&self, method: &str, mut params: Value) -> Value {
        params["account"] = json!(self.account);
        self.across(method, params).await
    }

    /// A call that spans every account, such as `calendar.events`.
    pub async fn across(&self, method: &str, params: Value) -> Value {
        self.core
            .addon_call(&self.view, method, params)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    pub async fn sync(&self) {
        let id = dockpost_model::AccountId(self.account.clone());
        self.core.sync_account(&id).await.unwrap();
    }

    pub async fn folder(&self, role: &str) -> String {
        let folders = self.call("mail.mailboxes", json!({})).await;
        let folder = folders
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["role"] == role);
        folder.unwrap_or_else(|| panic!("no {role} folder in {folders}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub async fn emails(&self, mailbox: &str) -> Vec<Value> {
        let page = self
            .call("mail.emails", json!({ "mailbox": mailbox }))
            .await;
        page.as_array().unwrap().clone()
    }

    /// Syncs until `mailbox` holds an email with `subject`; delivery takes a moment.
    pub async fn arrival(&self, mailbox: &str, subject: &str) -> Value {
        for _ in 0..30 {
            self.sync().await;
            if let Some(email) = self
                .emails(mailbox)
                .await
                .into_iter()
                .find(|e| e["subject"] == subject)
            {
                return email;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("{subject:?} never arrived");
    }

    /// Saves a draft to `to` and sends it.
    pub async fn send(&self, subject: &str, text: &str, reply_to: Option<&str>) {
        let message = json!({
            "to": [{ "email": self.user }], "subject": subject, "text": text, "replyToEmail": reply_to
        });
        let draft = self
            .call("mail.saveDraft", json!({ "message": message }))
            .await;
        let sent = self
            .call("mail.send", json!({ "draft": draft["id"] }))
            .await;
        assert_eq!(sent["queued"], false, "the server took it at once");
    }
}

/// Drafts, sending, answering, flags and moves.
pub async fn reads_writes_and_sends(client: Client) {
    client.sync().await;
    let (inbox, drafts, sent, trash) = (
        client.folder("inbox").await,
        client.folder("drafts").await,
        client.folder("sent").await,
        client.folder("trash").await,
    );
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();

    // A draft saved twice is one draft on the server.
    let message = json!({ "to": [], "subject": format!("Draft {stamp}"), "text": "first" });
    let draft = client
        .call("mail.saveDraft", json!({ "message": message }))
        .await;
    let edited = json!({ "to": [], "subject": format!("Draft {stamp}"), "text": "second" });
    client
        .call(
            "mail.saveDraft",
            json!({ "draft": draft["id"], "message": edited }),
        )
        .await;
    let local = client.call("mail.drafts", json!({})).await;
    assert_eq!(local[0]["saved"], true, "{local}");
    client.sync().await;
    let on_server: Vec<_> = client
        .emails(&drafts)
        .await
        .into_iter()
        .filter(|e| e["subject"] == format!("Draft {stamp}"))
        .collect();
    assert_eq!(on_server.len(), 1, "{on_server:?}");
    assert_eq!(on_server[0]["id"], local[0]["remoteId"]);
    client
        .call("mail.discardDraft", json!({ "draft": draft["id"] }))
        .await;

    // Sent to itself, it lands in the inbox and, sent, in the sent folder.
    let subject = format!("Hello {stamp}");
    client
        .send(&subject, "Hello from the integration test", None)
        .await;
    let received = client.arrival(&inbox, &subject).await;
    client.arrival(&sent, &subject).await;
    assert!(
        client
            .emails(&drafts)
            .await
            .iter()
            .all(|e| e["subject"] != subject)
    );

    let shown = client
        .call("mail.message", json!({ "email": received["id"] }))
        .await;
    let url = shown["url"].as_str().expect("a rendered message");
    let page = client
        .core
        .rendered(url.rsplit('/').next().unwrap())
        .unwrap();
    // clean_text escapes spaces too, so look for a single word.
    assert!(page.html.contains("integration"), "{}", page.html);

    // A reply joins the thread.
    let reply = format!("Re: {subject}");
    client.send(&reply, "Thanks", received["id"].as_str()).await;
    let answer = client.arrival(&inbox, &reply).await;
    assert_eq!(answer["thread"], received["thread"]);

    // Flags and moves reach the server.
    client
        .call(
            "mail.update",
            json!({ "email": received["id"], "flagged": true, "mailboxes": [trash] }),
        )
        .await;
    let trashed = client.arrival(&trash, &subject).await;
    assert_eq!(trashed["flags"]["flagged"], true);
    assert!(
        client
            .emails(&inbox)
            .await
            .iter()
            .all(|e| e["id"] != received["id"])
    );
}

/// Files go out and come back as they were.
pub async fn sends_files(mut client: Client) {
    let dir = std::env::temp_dir().join(format!(
        "dockpost-files-{}",
        client.account.replace([':', '/'], "-")
    ));
    let downloads = dir.join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    client.core = client.core.with_downloads(downloads);
    client.sync().await;
    let (inbox, drafts) = (client.folder("inbox").await, client.folder("drafts").await);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let subject = format!("Files {stamp}");
    // Every byte value, so a wrong encoding shows; far below what Stalwart takes an hour.
    let large: Vec<u8> = (0..5_000_000_u32).map(|i| i as u8).collect();
    let files = [("Übersicht 1.pdf", large), ("notes.txt", b"Hello".to_vec())];
    let paths: Vec<_> = files
        .iter()
        .map(|(name, content)| {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            path
        })
        .collect();

    let message = json!({ "to": [{ "email": client.user }], "subject": subject,
        "text": "See the files", "html": "<p>See the files</p>" });
    let draft = client
        .call("mail.saveDraft", json!({ "message": message }))
        .await;
    let account = dockpost_model::AccountId(client.account.clone());
    client
        .core
        .attach_files(&account, draft["id"].as_str().unwrap(), &paths)
        .await
        .unwrap();
    let sent = client
        .call("mail.send", json!({ "draft": draft["id"] }))
        .await;
    assert_eq!(sent["queued"], false, "the server took it at once");

    let received = client.arrival(&inbox, &subject).await;
    let listed = client
        .call("mail.attachments", json!({ "email": received["id"] }))
        .await;
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), files.len(), "{listed:?}");
    for (attachment, (name, content)) in listed.iter().zip(&files) {
        assert_eq!(attachment["name"], *name);
        let saved = client
            .call(
                "mail.saveAttachment",
                json!({ "email": received["id"], "attachment": attachment["id"] }),
            )
            .await;
        let path = saved["path"].as_str().unwrap_or_else(|| panic!("{saved}"));
        assert!(std::fs::read(path).unwrap() == *content, "{name} changed");
    }
    assert!(
        client
            .emails(&drafts)
            .await
            .iter()
            .all(|e| e["subject"] != subject),
        "the saved draft is gone"
    );
    // The server searches by each part of a query; its index may lag behind.
    let today = dockpost_model::Timestamp::now().strftime("%Y-%m-%d");
    let user = &client.user;
    let query = format!(
        "\"{subject}\" from:{user} to:{user} subject:{stamp} in:inbox after:{today} has:attachment"
    );
    let zone = dockpost_model::TimeZone::UTC;
    let search = async |query: &str| {
        let found = client.core.search_server(&account, query, false, &zone);
        serde_json::to_value(found.await.unwrap()).unwrap()["emails"].clone()
    };
    let started = std::time::Instant::now();
    loop {
        let found = search(&query).await;
        if found[0]["email"]["id"] == received["id"] {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{query}: {found}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    for other in ["from:nobody", "before:2020", "in:drafts"] {
        assert_eq!(
            search(&format!("subject:{stamp} {other}")).await,
            json!([]),
            "{other}"
        );
    }

    // The message comes back as it was sent, whole in its file.
    let source = client
        .call("mail.source", json!({ "email": received["id"] }))
        .await;
    let text = source["text"].as_str().unwrap_or_default();
    assert!(
        text.contains(&format!("Subject: {subject}")),
        "{source:.500}"
    );
    assert_eq!(source["complete"], false);
    let saved = client
        .call("mail.saveMessage", json!({ "email": received["id"] }))
        .await;
    let whole = std::fs::read(saved["path"].as_str().unwrap()).unwrap();
    assert!(whole.len() > 6_000_000, "{}", whole.len());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A series, one of its occurrences changed, and reminders.
pub async fn keeps_a_calendar(client: Client) {
    client.sync().await;
    let calendars = client.across("calendar.calendars", json!({})).await;
    let calendar = calendars[0]["id"].as_str().expect("a calendar").to_owned();
    assert_eq!(calendars[0]["reminders"], true);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let now = dockpost_model::Timestamp::now().as_millisecond();
    let at = |days: i64| {
        dockpost_model::Timestamp::from_millisecond(now + days * 86_400_000)
            .unwrap()
            .to_string()
    };
    let month = json!({ "from": at(0), "to": at(40) });
    let title = format!("Standup {stamp}");
    let series = |events: &Value| -> Vec<Value> {
        let events = events.as_array().unwrap().iter();
        events
            .filter(|e| e["title"].as_str().unwrap().ends_with(&stamp.to_string()))
            .cloned()
            .collect()
    };

    let reminders = |events: &[Value]| -> Vec<Value> {
        events.iter().map(|e| e["reminders"].clone()).collect()
    };

    // A weekly series the server stores once comes back as its occurrences.
    let mut event = json!({ "calendar": calendar, "title": title, "start": at(1),
        "end": dockpost_model::Timestamp::from_millisecond(now + 86_400_000 + 900_000)
            .unwrap().to_string(),
        "timeZone": "Europe/Berlin", "recurrence": { "frequency": "weekly", "count": 4 } });
    event["reminders"] = json!([15, 1440]);
    client
        .call("calendar.create", json!({ "event": event.clone() }))
        .await;
    let found = series(&client.across("calendar.events", month.clone()).await);
    assert_eq!(found.len(), 4, "{found:?}");
    assert_eq!(reminders(&found), vec![json!([15, 1440]); 4]);

    // One occurrence renamed, another removed, and the series stays.
    let mut renamed = event.clone();
    renamed["title"] = json!(format!("Retro {stamp}"));
    renamed["start"] = found[1]["start"].clone();
    renamed["end"] = found[1]["end"].clone();
    renamed.as_object_mut().unwrap().remove("recurrence");
    renamed["reminders"] = json!([]);
    client
        .call(
            "calendar.update",
            json!({ "id": found[1]["id"], "event": renamed, "scope": "occurrence" }),
        )
        .await;
    client
        .call(
            "calendar.remove",
            json!({ "id": found[2]["id"], "scope": "occurrence" }),
        )
        .await;
    let changed = series(&client.across("calendar.events", month.clone()).await);
    let titles: Vec<_> = changed.iter().map(|e| e["title"].clone()).collect();
    assert_eq!(
        titles,
        [json!(title), json!(format!("Retro {stamp}")), json!(title)],
        "{changed:?}"
    );
    let kept = [json!([15, 1440]), json!([]), json!([15, 1440])];
    assert_eq!(reminders(&changed), kept);
    // Left out, they stay, those of the changed occurrence too.
    for (at, title) in [(1, "Review"), (0, "Standup")] {
        let mut again = event.clone();
        again["title"] = json!(format!("{title} {stamp}"));
        again["start"] = changed[at]["start"].clone();
        again["end"] = changed[at]["end"].clone();
        again.as_object_mut().unwrap().remove("recurrence");
        again.as_object_mut().unwrap().remove("reminders");
        let scope = ["series", "occurrence"][at];
        let update = json!({ "id": changed[at]["id"], "event": again, "scope": scope });
        client.call("calendar.update", update).await;
    }
    let changed = series(&client.across("calendar.events", month.clone()).await);
    assert_eq!(reminders(&changed), kept, "{changed:?}");

    client
        .call(
            "calendar.remove",
            json!({ "id": found[0]["id"], "scope": "series" }),
        )
        .await;
    assert!(series(&client.across("calendar.events", month).await).is_empty());
}

/// A task from its creation to its end.
pub async fn keeps_tasks(client: Client) {
    client.sync().await;
    let lists = client.across("tasks.lists", json!({})).await;
    let title = format!("Task {}", dockpost_model::Timestamp::now());
    let task = json!({ "list": lists[0]["id"], "title": title, "notes": "One; two,\nthree",
        "due": "2026-12-24", "done": false, "important": true });
    let find = async || {
        let tasks = client
            .across("tasks.tasks", json!({ "includeDone": true }))
            .await;
        let tasks = tasks.as_array().unwrap().iter();
        tasks.filter(|t| t["title"] == title).cloned().collect()
    };
    let same = |found: &Value, task: &Value| {
        for (name, value) in task.as_object().unwrap() {
            assert_eq!(&found[name], value, "{name}");
        }
    };

    client.call("tasks.create", json!({ "task": task })).await;
    let found: Vec<Value> = find().await;
    same(&found[0], &task);
    let id = &found[0]["id"];

    let mut done = task.clone();
    (done["done"], done["important"], done["due"]) = (json!(true), json!(false), Value::Null);
    client
        .call("tasks.update", json!({ "id": id, "task": done }))
        .await;
    let found: Vec<Value> = find().await;
    same(&found[0], &done);

    client.call("tasks.remove", json!({ "id": id })).await;
    assert!(find().await.is_empty());
}

/// A contact from its creation to its end; one field after the other changes.
pub async fn keeps_contacts(client: Client) {
    client.sync().await;
    let books = client.across("contacts.books", json!({})).await;
    let surname = format!("Doe {}", dockpost_model::Timestamp::now());
    let person = json!({
        "name": format!("Dr. Ann {surname}"), "given": "Ann", "surname": surname,
        "company": "Example; Ltd", "jobTitle": "Baker", "birthday": "--02-29",
        "emails": [{ "label": "work", "value": "ann@example.com" }, { "label": "other", "value": "a@example.org" }],
        "phones": [{ "label": "mobile", "value": "+49 170 1234" }],
        "addresses": [{ "label": "home", "street": "Main St 1", "postcode": "12345", "town": "Town, South",
            "region": "", "country": "Germany" }],
        "notes": "Two\nlines",
    });
    let find = async || -> Option<Value> {
        let contacts = client.across("contacts.contacts", json!({})).await;
        let mut contacts = contacts.as_array().unwrap().iter();
        contacts.find(|c| c["surname"] == surname).cloned()
    };
    // Without the IDs, which the provider gives.
    let plain = |contact: &Value| {
        let mut contact = contact.clone();
        for list in ["emails", "phones", "addresses"] {
            for entry in contact[list].as_array_mut().unwrap() {
                entry.as_object_mut().unwrap().remove("id");
            }
        }
        contact
    };
    let same = |found: &Value, person: &Value| {
        let (found, person) = (plain(found), plain(person));
        for (name, value) in person.as_object().unwrap() {
            assert_eq!(&found[name], value, "{name}");
        }
    };

    let create = json!({ "book": books[0]["id"], "contact": person });
    client.call("contacts.create", create).await;
    let found = find().await.expect("the new contact");
    same(&found, &person);
    assert_eq!(found["more"], false, "{found}");

    let mut changed = person.clone();
    changed["emails"] =
        json!([found["emails"][1], { "label": "home", "value": "new@example.com" }]);
    changed["emails"][0]["value"] = json!("changed@example.org");
    changed["birthday"] = json!("1980-02-29");
    changed["addresses"] = json!([]);
    let contact =
        json!({ "emails": changed["emails"], "birthday": changed["birthday"], "addresses": [] });
    let update = json!({ "id": found["id"], "contact": contact });
    client.call("contacts.update", update).await;
    let found = find().await.expect("the changed contact");
    same(&found, &changed);

    client
        .call("contacts.remove", json!({ "id": found["id"] }))
        .await;
    assert!(find().await.is_none());
}

/// Someone else on a Stalwart who invites the user to meetings.
pub struct Organizer {
    /// Such as `http://localhost:8080`.
    pub server: &'static str,
}

impl Organizer {
    const USER: &str = "sam@example.com";

    async fn request(&self, path: &str, kind: &str, body: Option<String>) -> String {
        let password = std::env::var("DOCKPOST_STALWART_PASSWORD");
        let password = password.unwrap_or("dockpost-test".into());
        let (http, url) = (reqwest::Client::new(), format!("{}{path}", self.server));
        let request = match body {
            Some(body) => http.post(url).header("Content-Type", kind).body(body),
            None => http.get(url),
        };
        let answer = request.basic_auth(Self::USER, Some(password)).send().await;
        answer.unwrap().text().await.unwrap()
    }

    async fn account(&self) -> String {
        let session = self.request("/jmap/session", "", None).await;
        let session: Value = serde_json::from_str(&session).unwrap();
        let account = &session["primaryAccounts"]["urn:ietf:params:jmap:mail"];
        account.as_str().unwrap().to_owned()
    }

    async fn call(&self, calls: Value) -> Value {
        let using = ["core", "mail", "submission"].map(|c| format!("urn:ietf:params:jmap:{c}"));
        let body = json!({ "using": using, "methodCalls": calls }).to_string();
        let answer = self.request("/jmap/", "application/json", Some(body)).await;
        let answer: Value = serde_json::from_str(&answer).unwrap();
        answer["methodResponses"].clone()
    }

    /// Sends a message with this iCalendar object, as calendars do.
    async fn send(&self, to: &str, subject: &str, method: &str, calendar: &str) {
        let account = self.account().await;
        let raw = format!(
            "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{subject}@example.com>\r\n\
             MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
             --b\r\nContent-Type: text/plain\r\n\r\nCome!\r\n\
             --b\r\nContent-Type: text/calendar; method={method}; charset=utf-8\r\n\r\n{calendar}\r\n--b--\r\n",
            from = Self::USER
        );
        let upload = format!("/jmap/upload/{account}/");
        let blob = self.request(&upload, "message/rfc822", Some(raw)).await;
        let blob: Value = serde_json::from_str(&blob).unwrap();
        let about = self.call(json!([
            ["Mailbox/query", { "accountId": account, "filter": { "role": "sent" } }, "a"],
            ["Identity/get", { "accountId": account }, "b"]
        ]));
        let about = about.await;
        let sent = about[0][1]["ids"][0].as_str().unwrap();
        let done = self.call(json!([
            ["Email/import", { "accountId": account, "emails": { "e": {
                "blobId": blob["blobId"], "mailboxIds": { sent: true } } } }, "a"],
            ["EmailSubmission/set", { "accountId": account, "create": { "s": {
                "emailId": "#e", "identityId": about[1][1]["list"][0]["id"],
                "envelope": { "mailFrom": { "email": Self::USER }, "rcptTo": [{ "email": to }] }
            } } }, "b"]
        ]));
        let done = done.await;
        assert!(done[1][1]["created"]["s"].is_object(), "{done}");
    }

    /// The meeting a message invited to, unfolded.
    async fn object_of(&self, title: &str) -> String {
        let account = self.account().await;
        let found = self.call(json!([
            ["Email/query", { "accountId": account, "filter": { "subject": title } }, "q"],
            ["Email/get", { "accountId": account, "properties": ["bodyValues"],
                "fetchAllBodyValues": true,
                "#ids": { "resultOf": "q", "name": "Email/query", "path": "/ids" } }, "g"]
        ]));
        let found = found.await;
        let parts = found[1][1]["list"][0]["bodyValues"].as_object().unwrap();
        let mut texts = parts.values().filter_map(|part| part["value"].as_str());
        let object = texts.find(|text| text.contains("BEGIN:VCALENDAR"));
        let object = object.expect("an invitation").replace("\r\n", "\n");
        object.replace("\n ", "")
    }

    /// The messages about a meeting that came in: subject and source, the oldest first.
    async fn heard(&self, title: &str) -> Vec<(String, String)> {
        let account = self.account().await;
        let found = self.call(json!([
            ["Email/query", { "accountId": account, "filter": { "from": "jane@example.com" },
                "sort": [{ "property": "receivedAt", "isAscending": true }] }, "q"],
            ["Email/get", { "accountId": account, "properties": ["subject", "blobId"],
                "#ids": { "resultOf": "q", "name": "Email/query", "path": "/ids" } }, "g"]
        ]));
        let mut heard = Vec::new();
        for email in found.await[1][1]["list"].as_array().unwrap() {
            let (subject, blob) = (email["subject"].as_str().unwrap(), email["blobId"].as_str());
            if subject.contains(title) {
                let path = format!(
                    "/jmap/download/{account}/{}/m?accept=text/plain",
                    blob.unwrap()
                );
                heard.push((subject.to_owned(), self.request(&path, "", None).await));
            }
        }
        heard
    }
}

/// Answers an invitation, follows its changes, and has the organizer hear of each answer once.
pub async fn answers_invitations(client: Client, sam: Organizer) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let title = format!("Meeting{stamp}");
    let soon = dockpost_model::Timestamp::now().as_second() / 86_400 * 86_400 + 3 * 86_400;
    let time = |hour: i64| dockpost_model::Timestamp::from_second(soon + hour * 3600).unwrap();
    let object = |method: &str, sequence: u32, hour: i64| {
        let compact = |t: dockpost_model::Timestamp| t.strftime("%Y%m%dT%H%M%SZ").to_string();
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\n\
             UID:{title}@example.com\r\nSEQUENCE:{sequence}\r\nDTSTAMP:2027010{}T000000Z\r\n\
             DTSTART:{}\r\nDTEND:{}\r\nSUMMARY:{title}\r\nORGANIZER;CN=Sam:mailto:sam@example.com\r\n\
             ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            sequence + 1,
            compact(time(hour)),
            compact(time(hour + 1)),
            client.user
        )
    };
    let starts = async || -> Vec<String> {
        let range = json!({ "from": time(0), "to": time(24) });
        let events = client.across("calendar.events", range).await;
        let events = events.as_array().unwrap().clone().into_iter();
        let ours = events.filter(|e| e["title"] == title.as_str());
        ours.map(|e| e["start"].as_str().unwrap().to_owned())
            .collect()
    };
    let arrived = async |subject: &str| -> Value {
        let inbox = client.folder("inbox").await;
        client.arrival(&inbox, subject).await["id"].clone()
    };
    let show = async |email: &Value| {
        client
            .call("mail.invitation", json!({ "email": email }))
            .await
    };
    let answer = async |email: &Value, answer: &str| {
        let params = json!({ "email": email, "answer": answer });
        let done = client.call("mail.answerInvitation", params).await;
        assert!(done["calendarError"].is_null(), "{done}");
    };

    client.sync().await;
    let first = format!("{title}-1");
    sam.send(&client.user, &first, "REQUEST", &object("REQUEST", 0, 9))
        .await;
    let first = arrived(&first).await;
    let shown = show(&first).await;
    // Some servers put it into the calendar as soon as it comes, unanswered.
    assert_eq!(
        (&shown["kind"], &shown["answer"]),
        (&json!("request"), &json!(null)),
        "{shown}"
    );
    answer(&first, "accepted").await;
    answer(&first, "accepted").await;
    let shown = show(&first).await;
    assert_eq!(
        (&shown["answer"], &shown["inCalendar"]),
        (&json!("accepted"), &json!(true))
    );
    assert_eq!(starts().await, [time(9).to_string()]);

    let moved = format!("{title}-2");
    sam.send(&client.user, &moved, "REQUEST", &object("REQUEST", 1, 14))
        .await;
    let moved = arrived(&moved).await;
    assert_eq!(show(&moved).await["state"], "changed");
    answer(&moved, "tentative").await;
    assert_eq!(starts().await, [time(14).to_string()]);
    assert_eq!(show(&first).await["state"], "outdated");

    let off = format!("{title}-3");
    sam.send(&client.user, &off, "CANCEL", &object("CANCEL", 2, 14))
        .await;
    let off = arrived(&off).await;
    let shown = show(&off).await;
    assert_eq!(shown["kind"], "cancelled");
    // Unless the server took it out already.
    if shown["inCalendar"] == true {
        answer(&off, "removed").await;
    }
    client.sync().await;
    assert!(starts().await.is_empty());

    // Long enough for a server that answers by itself.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let heard = sam.heard(&title).await;
    let subjects: Vec<_> = heard.iter().map(|(subject, _)| subject.clone()).collect();
    assert_eq!(
        subjects,
        [format!("Accepted: {title}"), format!("Maybe: {title}")]
    );
    let source = heard[0].1.to_lowercase();
    assert!(
        source.contains("multipart/alternative") && source.contains("text/calendar"),
        "{source}"
    );
    assert!(
        source.contains("method=\"reply\"") || source.contains("method=reply"),
        "{source}"
    );
}

/// For an add-on that invites guests and reads what they answer.
pub const GUESTS: &str = r#"["mail:read", "calendar:read", "calendar:write", "calendar:invite"]"#;

/// Invites sam, follows the answer, and has sam hear of each change exactly once.
pub async fn invites_guests(client: Client, sam: Organizer) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let title = format!("Lunch{}", now.as_millis());
    let day = dockpost_model::Timestamp::now().as_second() / 86_400 * 86_400 + 4 * 86_400;
    let time = |hour: i64| dockpost_model::Timestamp::from_second(day + hour * 3600).unwrap();
    let event = async || {
        let range = json!({ "from": time(0), "to": time(24) });
        let events = client.across("calendar.events", range).await;
        let mut events = events.as_array().unwrap().clone().into_iter();
        events.find(|e| e["title"] == title.as_str())
    };
    // Each way sends by itself what it has to, so a message too many would show here.
    let heard = async |count: usize| {
        for _ in 0..40 {
            if sam.heard(&title).await.len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        let heard = sam.heard(&title).await;
        let subjects: Vec<_> = heard.iter().map(|(subject, _)| subject).collect();
        assert_eq!(heard.len(), count, "{subjects:?}");
        heard.last().unwrap().1.to_lowercase()
    };

    client.sync().await;
    let calendars = client.across("calendar.calendars", Value::Null).await;
    let calendars = calendars.as_array().unwrap();
    let own = |c: &&Value| c["isDefault"] == true && c["account"] == client.account.as_str();
    let calendar = calendars.iter().find(own).unwrap();
    assert_eq!(calendar["guests"], true, "{calendar}");
    let details = |hour: i64, reminders: Value| {
        json!({ "calendar": calendar["id"], "title": title, "start": time(hour),
            "end": time(hour + 1), "timeZone": "Europe/Berlin", "reminders": reminders })
    };
    let mut new = details(11, json!([10]));
    new["guests"] = json!([{ "name": "Sam", "email": Organizer::USER }]);
    client
        .call("calendar.create", json!({ "event": new }))
        .await;
    let invitation = heard(1).await;
    assert!(invitation.contains("method=\"request\"") || invitation.contains("method=request"));
    let planned = event().await.unwrap();
    assert_eq!(planned["isOrganizer"], true);
    assert_eq!(planned["guests"][0]["email"], Organizer::USER);
    assert_eq!(planned["guests"][0]["response"], "none");

    let object = sam.object_of(&title).await;
    let uid = object.split_once("\nUID:").unwrap().1;
    let uid = uid.lines().next().unwrap();
    let compact = |t: dockpost_model::Timestamp| t.strftime("%Y%m%dT%H%M%SZ").to_string();
    let reply = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\n\
         UID:{uid}\r\nSEQUENCE:0\r\nDTSTAMP:{}\r\nDTSTART:{}\r\nSUMMARY:{title}\r\n\
         ORGANIZER:mailto:{}\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        compact(dockpost_model::Timestamp::now()),
        compact(time(11)),
        client.user,
        Organizer::USER,
    );
    let subject = format!("{title}-yes");
    sam.send(&client.user, &subject, "REPLY", &reply).await;
    let inbox = client.folder("inbox").await;
    let answer = client.arrival(&inbox, &subject).await["id"].clone();
    let params = json!({ "email": answer, "answers": true });
    let shown = client.call("mail.invitation", params).await;
    assert_eq!(
        (&shown["kind"], &shown["answer"]),
        (&json!("answer"), &json!("accepted")),
        "{shown}"
    );
    client.sync().await;
    assert_eq!(event().await.unwrap()["guests"][0]["response"], "accepted");

    // A reminder is the user's alone. What a server makes of that is its own affair.
    let change = async |event: Value| {
        let id = self::find_id(&client, &title, time(0), time(24)).await;
        let params = json!({ "id": id, "event": event, "scope": "series" });
        client.call("calendar.update", params).await;
    };
    change(details(11, json!([30]))).await;
    heard(1).await;
    assert_eq!(event().await.unwrap()["guests"][0]["response"], "accepted");

    change(details(14, json!([30]))).await;
    heard(2).await;
    let moved = event().await.unwrap();
    assert_eq!(moved["start"], time(14).to_string());
    assert_eq!(moved["guests"][0]["response"], "none", "{moved}");

    let id = self::find_id(&client, &title, time(0), time(24)).await;
    client.call("calendar.remove", json!({ "id": id })).await;
    let cancelled = heard(3).await;
    assert!(cancelled.contains("method=\"cancel\"") || cancelled.contains("method=cancel"));
    assert!(event().await.is_none());

    // A series is one invitation that says how it repeats.
    let weekly = format!("Weekly{}", now.as_millis());
    let mut series = details(16, json!([10]));
    series["title"] = json!(weekly);
    series["recurrence"] = json!({ "frequency": "weekly" });
    series["guests"] = json!([{ "name": null, "email": Organizer::USER }]);
    client
        .call("calendar.create", json!({ "event": series }))
        .await;
    for _ in 0..40 {
        if !sam.heard(&weekly).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let object = sam.object_of(&weekly).await;
    assert!(object.contains("RRULE:FREQ=WEEKLY"), "{object}");
    let range = json!({ "from": time(0), "to": time(15 * 24) });
    let events = client.across("calendar.events", range).await;
    let found = events.as_array().unwrap().iter();
    let found: Vec<_> = found.filter(|e| e["title"] == weekly.as_str()).collect();
    assert_eq!(found.len(), 3, "{events}");
    let all = json!({ "id": found[0]["id"], "scope": "series" });
    client.call("calendar.remove", all).await;
}

async fn find_id(
    client: &Client,
    title: &str,
    from: dockpost_model::Timestamp,
    to: dockpost_model::Timestamp,
) -> Value {
    let events = client.across("calendar.events", json!({ "from": from, "to": to }));
    let events = events.await;
    let mut events = events.as_array().unwrap().iter();
    events.find(|e| e["title"] == title).unwrap()["id"].clone()
}
