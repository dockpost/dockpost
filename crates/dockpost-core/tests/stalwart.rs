//! Against a real JMAP server: start one with `scripts/stalwart-test-server.sh`, then run
//! `cargo test -p dockpost-core --test stalwart -- --ignored`.

mod common;

use common::{Client, MAIL};
use dockpost_cache::Cache;
use dockpost_core::{Core, ReqwestTransport, Secret};
use serde_json::{Value, json};

const SERVER: &str = "http://localhost:8080";
const USER: &str = "jane@example.com";

/// Signs a fresh core in to the test account, for an add-on holding `permissions`.
async fn connect(permissions: &str) -> Client {
    common::keychain();
    let password = std::env::var("DOCKPOST_STALWART_PASSWORD").unwrap_or("dockpost-test".into());
    let core = Core::new(
        Cache::open_in_memory().unwrap(),
        ReqwestTransport::new().unwrap(),
    )
    .with_dev_providers()
    .unwrap();
    let found = core.discover(SERVER).await.expect("discovery");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].sign_in.contains(&dockpost_addon::SignIn::Password));
    let account = core
        .add_account(
            &found[0].provider,
            &found[0].server,
            USER,
            Secret::new(password),
        )
        .await
        .expect("sign-in");
    assert!(account.contracts.iter().any(|c| c.name == "mail.store"));
    Client::new(core, account.id.0, USER, permissions)
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn reads_writes_and_sends_on_a_real_server() {
    common::reads_writes_and_sends(connect(MAIL).await).await;
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn sends_files_through_a_real_server() {
    common::sends_files(connect(MAIL).await).await;
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn keeps_a_calendar_on_a_real_server() {
    common::keeps_a_calendar(connect(common::CALENDAR).await).await;
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn keeps_tasks_on_a_real_server() {
    common::keeps_tasks(connect(r#"["tasks:read", "tasks:write"]"#).await).await;
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn keeps_contacts_on_a_real_server() {
    common::keeps_contacts(connect(r#"["contacts:read", "contacts:write"]"#).await).await;
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn answers_invitations_through_a_real_server() {
    let all = r#"["mail:read", "mail:write", "mail:send", "calendar:read"]"#;
    let sam = common::Organizer { server: SERVER };
    common::answers_invitations(connect(all).await, sam).await;
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn invites_guests_through_a_real_server() {
    let sam = common::Organizer { server: SERVER };
    common::invites_guests(connect(common::GUESTS).await, sam).await;
}

/// One request to the server itself, as another mail app would make it.
async fn elsewhere(method: &str, mut arguments: Value) -> Value {
    let password = std::env::var("DOCKPOST_STALWART_PASSWORD").unwrap_or("dockpost-test".into());
    let http = reqwest::Client::new();
    let send = async |request: reqwest::RequestBuilder| -> Value {
        let answer = request.basic_auth(USER, Some(&password)).send().await;
        serde_json::from_str(&answer.unwrap().text().await.unwrap()).unwrap()
    };
    let session = send(http.get(format!("{SERVER}/jmap/session"))).await;
    arguments["accountId"] = session["primaryAccounts"]["urn:ietf:params:jmap:mail"].clone();
    let request = json!({
        "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
        "methodCalls": [[method, arguments, "c0"]]
    });
    let request = http
        .post(format!("{SERVER}/jmap/"))
        .header("Content-Type", "application/json")
        .body(request.to_string());
    send(request).await["methodResponses"][0][1].clone()
}

#[tokio::test]
#[ignore = "needs a JMAP server: scripts/stalwart-test-server.sh"]
async fn syncs_more_changes_than_the_server_hands_out_at_once() {
    let client = connect(MAIL).await;
    client.sync().await;
    let folder = json!({ "create": { "f": { "name": "Many at once" } } });
    let folder = elsewhere("Mailbox/set", folder).await["created"]["f"]["id"].clone();
    let email = json!({
        "mailboxIds": { folder.as_str().unwrap(): true },
        "subject": "One of many",
        "textBody": [{ "partId": "1", "type": "text/plain" }],
        "bodyValues": { "1": { "value": "Hello" } }
    });
    for _ in 0..3 {
        let create: serde_json::Map<_, _> =
            (0..200).map(|n| (format!("e{n}"), email.clone())).collect();
        elsewhere("Email/set", json!({ "create": create })).await;
    }

    let id = dockpost_model::AccountId(client.account.clone());
    let synced = client.core.sync_account(&id).await;

    let page = json!({ "mailbox": folder, "offset": 500, "limit": 500 });
    let rest = client.call("mail.emails", page).await;
    let gone = json!({ "destroy": [folder], "onDestroyRemoveEmails": true });
    elsewhere("Mailbox/set", gone).await;
    synced.unwrap();
    assert_eq!(rest.as_array().unwrap().len(), 100);
}
