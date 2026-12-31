//! Against a real JMAP server: start one with `scripts/stalwart-test-server.sh`, then run
//! `cargo test -p dockpost-core --test stalwart -- --ignored`.

mod common;

use common::{Client, MAIL};
use dockpost_cache::Cache;
use dockpost_core::{Core, ReqwestTransport, Secret};

const SERVER: &str = "http://localhost:8080";
const USER: &str = "jane@example.com";

/// Signs a fresh core in to the test account, for an add-on holding `permissions`.
async fn connect(permissions: &str) -> Client {
    keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());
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
