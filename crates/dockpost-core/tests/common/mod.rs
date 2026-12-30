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

/// With the IMAP provider built in `DOCKPOST_IMAP_DIST`, and a keychain in memory.
pub fn imap_core() -> Core<ReqwestTransport> {
    // One for all tests: they run at once.
    static KEYCHAIN: std::sync::Once = std::sync::Once::new();
    KEYCHAIN.call_once(|| {
        keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());
    });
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
    std::fs::remove_dir_all(dir).unwrap();
}
