//! The IMAP provider with a mailbox at a real provider, which `scripts/test-mailbox.sh` runs.
//! Use a mailbox made for this: the test writes to it, and removes all mail and folders whose
//! names begin with [`MARK`].

mod common;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{Client, MAIL};
use dockpost_core::{Secret, Synced};
use dockpost_model::TimeZone;
use serde_json::{Value, json};

/// Begins the subject of every message and the name of every folder the test makes.
const MARK: &str = "Dockpost test";
/// Real providers take their time to deliver.
const PATIENCE: Duration = Duration::from_secs(180);

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

/// Signs in the way a user does: with the address and what discovery finds for it.
async fn connect() -> Client {
    let core = common::imap_core();
    let address = setting("DOCKPOST_TEST_ADDRESS");
    let (imap, smtp, username) = match std::env::var("DOCKPOST_TEST_SERVERS") {
        Ok(servers) => {
            let (imap, smtp) = servers.split_once(' ').expect("two URLs");
            (imap.to_owned(), smtp.to_owned(), address.clone())
        }
        Err(_) => {
            let found = core.discover(&address).await.unwrap();
            let [service] = found.as_slice() else {
                panic!("not one service: {found:?}");
            };
            (
                service.server.clone(),
                service.smtp.clone().expect("a server for sending"),
                service.username.clone().unwrap_or_else(|| address.clone()),
            )
        }
    };
    println!("{imap} and {smtp}");
    let account = core
        .add_account_with_servers(
            "dockpost.imap",
            &[("imap", &imap), ("smtp", &smtp)],
            &address,
            &username,
            Secret::new(setting("DOCKPOST_TEST_PASSWORD")),
        )
        .await
        .expect("sign-in");
    assert_eq!(account.name, address);
    let client = Client::new(core, account.id.0, &address, MAIL);
    client.sync().await;
    client
}

async fn folders(client: &Client) -> Vec<Value> {
    let folders = client.call("mail.mailboxes", json!({})).await;
    folders.as_array().unwrap().clone()
}

fn is_marked(value: &Value) -> bool {
    value.as_str().is_some_and(|text| text.starts_with(MARK))
}

/// The emails in `mailbox` with this subject.
async fn named(client: &Client, mailbox: &str, subject: &str) -> Vec<Value> {
    let mut emails = client.emails(mailbox).await;
    emails.retain(|e| e["subject"] == subject);
    emails
}

async fn arrival(client: &Client, mailbox: &str, subject: &str) -> Value {
    let started = Instant::now();
    while started.elapsed() < PATIENCE {
        if let Some(email) = named(client, mailbox, subject).await.pop() {
            return email;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        client.sync().await;
    }
    let spam = client.folder("junk").await;
    let spam = named(client, &spam, subject).await.len();
    panic!("{subject:?} never arrived; {spam} among the spam");
}

/// Removes what this test made, also in earlier runs that broke off.
async fn clean_up(client: &Client) {
    for folder in folders(client).await {
        for email in client.emails(folder["id"].as_str().unwrap()).await {
            if is_marked(&email["subject"]) {
                client
                    .call("mail.remove", json!({ "email": email["id"] }))
                    .await;
            }
        }
    }
    client.sync().await;
    for folder in folders(client).await {
        if is_marked(&folder["name"]) {
            let params = json!({ "mailbox": folder["id"] });
            // The first time it goes to the trash, unless it was there.
            if client.call("mail.removeFolder", params.clone()).await["gone"] != true {
                client.call("mail.removeFolder", params).await;
            }
        }
    }
    client.sync().await;
}

#[tokio::test]
#[ignore = "needs a mailbox at a real provider"]
async fn works_with_a_real_mailbox() {
    let client = connect().await;
    let account = dockpost_model::AccountId(client.account.clone());
    for folder in folders(&client).await {
        println!("{} {}", folder["role"], folder["name"]);
    }
    for role in ["inbox", "drafts", "sent", "trash", "junk"] {
        let with_role = folders(&client).await;
        let with_role = with_role.iter().filter(|f| f["role"] == role).count();
        assert_eq!(with_role, 1, "folders that are {role}");
    }
    clean_up(&client).await;
    let (inbox, drafts, sent) = (
        client.folder("inbox").await,
        client.folder("drafts").await,
        client.folder("sent").await,
    );

    // Another client hears of the message without asking.
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let word = format!("w{}", stamp.as_secs());
    let subject = format!("{MARK} Grüße {word}");
    let other = connect().await;
    let (synced, mut syncs) = tokio::sync::mpsc::unbounded_channel();
    let mut on_sync = move |result: Result<Synced, &dockpost_core::Error>| {
        if matches!(result.expect("a sync"), Synced::Mail) {
            let _ = synced.send(());
        }
    };
    let look = async {
        syncs.recv().await;
        client
            .send(&subject, "Schöne Grüße vom Integrationstest", None)
            .await;
        let started = Instant::now();
        while named(&other, &other.folder("inbox").await, &subject)
            .await
            .is_empty()
        {
            syncs.recv().await;
        }
        println!("heard of new mail after {:?}", started.elapsed());
    };
    tokio::select! {
        error = other.core.watch(&account, &mut on_sync) => panic!("{error}"),
        heard = tokio::time::timeout(PATIENCE, look) => heard.expect("news"),
    }

    // Some servers keep a copy of what is sent themselves, others do not: there is one either way.
    let email = arrival(&client, &inbox, &subject).await;
    arrival(&client, &sent, &subject).await;
    client.sync().await;
    assert_eq!(named(&client, &sent, &subject).await.len(), 1, "sent");
    assert_eq!(named(&client, &inbox, &subject).await.len(), 1, "inbox");
    assert_eq!(named(&client, &drafts, &subject).await.len(), 0, "drafts");
    let shown = client
        .call("mail.message", json!({ "email": email["id"] }))
        .await;
    let url = shown["url"].as_str().expect("a rendered message");
    let page = client.core.rendered(url.rsplit('/').next().unwrap());
    let page = page.unwrap().html;
    assert!(page.contains("Integrationstest"), "{page}");

    // The server's own search finds it.
    let started = Instant::now();
    loop {
        let zone = TimeZone::UTC;
        let found = client.core.search_server(&account, &word, false, &zone);
        let found = serde_json::to_value(found.await.unwrap()).unwrap();
        let hits = found["emails"].as_array().unwrap();
        if hits.iter().any(|h| h["email"]["id"] == email["id"]) {
            break;
        }
        // An index may lag behind.
        assert!(started.elapsed() < PATIENCE, "{found}");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    // Read, flagged and moved into a new folder, as a client that signs in afresh sees it.
    let folder = format!("{MARK} Bücher {word}");
    let made = client
        .call("mail.createFolder", json!({ "name": folder }))
        .await;
    let params =
        json!({ "email": email["id"], "seen": true, "flagged": true, "mailboxes": [made["id"]] });
    client.call("mail.update", params).await;
    client.sync().await;
    let fresh = connect().await;
    let there = folders(&fresh).await;
    let there = there.iter().find(|f| f["name"] == folder.as_str());
    let there = there.expect("the new folder")["id"].as_str().unwrap();
    let moved = named(&fresh, there, &subject).await;
    assert_eq!(moved.len(), 1, "moved");
    assert_eq!(moved[0]["flags"]["seen"], true, "{}", moved[0]);
    assert_eq!(moved[0]["flags"]["flagged"], true, "{}", moved[0]);
    let left = named(&fresh, &fresh.folder("inbox").await, &subject).await;
    assert_eq!(left.len(), 0, "left in the inbox");

    // Nothing stays behind.
    clean_up(&client).await;
    let fresh = connect().await;
    for folder in folders(&fresh).await {
        assert!(!is_marked(&folder["name"]), "{folder}");
        for email in fresh.emails(folder["id"].as_str().unwrap()).await {
            assert!(!is_marked(&email["subject"]), "{folder}: {email}");
        }
    }
}
