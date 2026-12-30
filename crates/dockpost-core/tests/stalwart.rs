//! Against a real JMAP server: start one with `scripts/stalwart-test-server.sh`, then run
//! `cargo test -p dockpost-core --test stalwart -- --ignored`.

mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::{Client, MAIL};
use dockpost_cache::Cache;
use dockpost_core::{Core, ReqwestTransport, Secret};
use serde_json::{Value, json};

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
    let client = connect(r#"["calendar:read", "calendar:write"]"#).await;
    client.sync().await;
    let calendars = client.across("calendar.calendars", json!({})).await;
    let calendar = calendars[0]["id"].as_str().expect("a calendar").to_owned();
    // An older add-on has none.
    let reminds = calendars[0]["reminders"] == true;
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
    if reminds {
        event["reminders"] = json!([15, 1440]);
    }
    client
        .call("calendar.create", json!({ "event": event.clone() }))
        .await;
    let found = series(&client.across("calendar.events", month.clone()).await);
    assert_eq!(found.len(), 4, "{found:?}");
    if reminds {
        assert_eq!(reminders(&found), vec![json!([15, 1440]); 4]);
    }

    // One occurrence renamed, another removed, and the series stays.
    let mut renamed = event.clone();
    renamed["title"] = json!(format!("Retro {stamp}"));
    renamed["start"] = found[1]["start"].clone();
    renamed["end"] = found[1]["end"].clone();
    renamed.as_object_mut().unwrap().remove("recurrence");
    if reminds {
        renamed["reminders"] = json!([]);
    }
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
    if reminds {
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
    }

    client
        .call(
            "calendar.remove",
            json!({ "id": found[0]["id"], "scope": "series" }),
        )
        .await;
    assert!(series(&client.across("calendar.events", month).await).is_empty());
}
