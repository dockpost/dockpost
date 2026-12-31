use super::*;

fn account_id() -> AccountId {
    AccountId("local-1".to_owned())
}

fn cache_with_account() -> Cache {
    let mut cache = Cache::open_in_memory().unwrap();
    cache.upsert_account(&account()).unwrap();
    cache
}

fn account() -> Account {
    Account {
        id: account_id(),
        provider: "dockpost.jmap".to_owned(),
        remote_id: "A13824".to_owned(),
        name: "jane@example.com".to_owned(),
        server: "https://jmap.example.com/jmap/session".to_owned(),
        contracts: vec![contract("mail.store", true)],
    }
}

fn contract(name: &str, enabled: bool) -> Contract {
    Contract {
        name: name.to_owned(),
        enabled,
    }
}

#[test]
fn keeps_the_users_choice_of_contracts_when_an_account_signs_in_again() {
    let mut cache = cache_with_account();
    let mut again = account();
    again.contracts = vec![
        contract("calendar.store", true),
        contract("mail.store", true),
    ];
    assert!(
        cache
            .set_contract(&account_id(), "mail.store", false)
            .unwrap()
    );
    assert!(!cache.set_contract(&account_id(), "tasks", true).unwrap());

    cache.upsert_account(&again).unwrap();

    let stored = &cache.accounts().unwrap()[0];
    assert_eq!(
        stored.contracts,
        vec![
            contract("calendar.store", true),
            contract("mail.store", false)
        ]
    );
    assert!(!stored.uses("mail.store"));
}

fn email(id: &str, received_at: &str, mailboxes: &[&str]) -> Email {
    Email {
        account: account_id(),
        remote_id: id.to_owned(),
        thread: format!("t-{id}"),
        mailboxes: mailboxes.iter().map(|m| m.to_string()).collect(),
        flags: Flags {
            seen: true,
            flagged: false,
            answered: true,
            draft: false,
        },
        from: vec![Address {
            name: Some("Joe Bloggs".to_owned()),
            email: "joe@example.com".to_owned(),
        }],
        to: vec![
            Address {
                name: None,
                email: "jane@example.com".to_owned(),
            },
            Address {
                name: Some("Team".to_owned()),
                email: "team@example.com".to_owned(),
            },
        ],
        subject: format!("Subject {id}"),
        received_at: received_at.parse().unwrap(),
        preview: "Shall we meet at noon?".to_owned(),
        size: 1840,
        has_attachment: false,
    }
}

#[test]
fn migrates_an_empty_database_and_reopens_it() {
    let dir = std::env::temp_dir().join(format!("dockpost-cache-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cache.db");

    let cache = Cache::open(&path, &KEY).unwrap();
    assert_eq!(cache.schema_version().unwrap(), MIGRATIONS.len());
    drop(cache);
    assert_eq!(
        Cache::open(&path, &KEY).unwrap().schema_version().unwrap(),
        MIGRATIONS.len()
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn refuses_a_schema_newer_than_this_build() {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();

    assert!(matches!(
        Cache::init(conn),
        Err(Error::NewerSchema { found: 99, .. })
    ));
}

#[test]
fn round_trips_accounts_and_sync_state() {
    let cache = cache_with_account();

    let accounts = cache.accounts().unwrap();
    assert_eq!(accounts[0].remote_id, "A13824");
    assert_eq!(accounts[0].server, "https://jmap.example.com/jmap/session");
    assert_eq!(cache.sync_state(&account_id(), "Email").unwrap(), None);
    cache.set_sync_state(&account_id(), "Email", "s1").unwrap();
    cache.set_sync_state(&account_id(), "Email", "s2").unwrap();
    assert_eq!(
        cache.sync_state(&account_id(), "Email").unwrap().as_deref(),
        Some("s2")
    );
}

#[test]
fn round_trips_and_updates_mailboxes() {
    let mut cache = cache_with_account();
    let mut inbox = Mailbox {
        account: account_id(),
        remote_id: "m1".to_owned(),
        name: "Inbox".to_owned(),
        parent: None,
        role: Some(Role::Inbox),
        sort_order: 1,
        total: 10,
        unread: 3,
    };
    let projects = Mailbox {
        remote_id: "m2".to_owned(),
        name: "Projects".to_owned(),
        parent: Some("m1".to_owned()),
        role: None,
        sort_order: 2,
        ..inbox.clone()
    };
    cache
        .upsert_mailboxes(&[inbox.clone(), projects.clone()])
        .unwrap();
    inbox.unread = 0;
    cache
        .upsert_mailboxes(std::slice::from_ref(&inbox))
        .unwrap();

    assert_eq!(cache.mailboxes(&account_id()).unwrap(), [inbox, projects]);
    cache
        .remove_mailboxes(&account_id(), &["m2".to_owned()])
        .unwrap();
    assert_eq!(cache.mailboxes(&account_id()).unwrap().len(), 1);
}

#[test]
fn round_trips_emails_and_pages_a_mailbox_newest_first() {
    let mut cache = cache_with_account();
    let older = email("e1", "2026-12-07T08:00:00Z", &["m1"]);
    let newer = email("e2", "2026-12-08T09:30:00Z", &["m1", "m2"]);
    let elsewhere = email("e3", "2026-12-08T10:00:00Z", &["m2"]);
    cache
        .upsert_emails(&[older.clone(), newer.clone(), elsewhere])
        .unwrap();

    assert_eq!(
        cache.email(&account_id(), "e2").unwrap(),
        Some(newer.clone())
    );
    assert_eq!(
        cache.emails_in_mailbox(&account_id(), "m1", 0, 50).unwrap(),
        [newer.clone(), older.clone()]
    );
    assert_eq!(
        cache.emails_in_mailbox(&account_id(), "m1", 1, 50).unwrap(),
        [older]
    );
    assert_eq!(cache.email(&account_id(), "missing").unwrap(), None);
}

#[test]
fn pages_conversations_with_their_emails_from_other_mailboxes() {
    let mut cache = cache_with_account();
    let role = |id: &str, role| Mailbox {
        account: account_id(),
        remote_id: id.to_owned(),
        name: id.to_owned(),
        parent: None,
        role: Some(role),
        sort_order: 0,
        total: 0,
        unread: 0,
    };
    cache
        .upsert_mailboxes(&[
            role("inbox", Role::Inbox),
            role("sent", Role::Sent),
            role("drafts", Role::Drafts),
            role("trash", Role::Trash),
        ])
        .unwrap();
    let within = |thread: &str, id: &str, at: &str, mailbox: &str| Email {
        thread: thread.to_owned(),
        ..email(id, at, &[mailbox])
    };
    cache
        .upsert_emails(&[
            within("t1", "question", "2026-12-07T08:00:00Z", "inbox"),
            within("t2", "other", "2026-12-07T09:00:00Z", "inbox"),
            within("t1", "answer", "2026-12-07T10:00:00Z", "sent"),
            within("t1", "thanks", "2026-12-07T11:00:00Z", "inbox"),
            within("t2", "late answer", "2026-12-07T12:00:00Z", "sent"),
            within("t1", "draft", "2026-12-07T13:00:00Z", "drafts"),
            within("t1", "deleted", "2026-12-07T14:00:00Z", "trash"),
            within("t3", "elsewhere", "2026-12-07T15:00:00Z", "sent"),
        ])
        .unwrap();
    let page = |mailbox: &str, offset, limit| -> Vec<String> {
        cache
            .conversations_in_mailbox(&account_id(), mailbox, offset, limit)
            .unwrap()
            .into_iter()
            .map(|e| e.remote_id)
            .collect()
    };

    // One's own answer does not move a conversation up.
    assert_eq!(page("inbox", 0, 1), ["thanks", "answer", "question"]);
    assert_eq!(page("inbox", 1, 1), ["late answer", "other"]);
    assert_eq!(
        page("trash", 0, 9),
        ["deleted", "thanks", "answer", "question"]
    );
}

#[test]
fn an_update_replaces_flags_mailboxes_and_addresses() {
    let mut cache = cache_with_account();
    let mut e = email("e1", "2026-12-08T09:30:00Z", &["m1"]);
    cache.upsert_emails(std::slice::from_ref(&e)).unwrap();

    e.flags.flagged = true;
    e.mailboxes = vec!["m9".to_owned()];
    e.to.truncate(1);
    cache.upsert_emails(std::slice::from_ref(&e)).unwrap();

    assert_eq!(cache.email(&account_id(), "e1").unwrap(), Some(e));
    assert!(
        cache
            .emails_in_mailbox(&account_id(), "m1", 0, 50)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn round_trips_attachments_and_threads() {
    let mut cache = cache_with_account();
    cache
        .upsert_emails(&[email("e1", "2026-12-08T09:30:00Z", &["m1"])])
        .unwrap();
    let attachments = [
        Attachment {
            remote_id: "b1".to_owned(),
            name: Some("report.pdf".to_owned()),
            media_type: "application/pdf".to_owned(),
            size: 52_000,
            inline: false,
        },
        Attachment {
            remote_id: "b2".to_owned(),
            name: None,
            media_type: "image/png".to_owned(),
            size: 2048,
            inline: true,
        },
    ];
    cache
        .set_attachments(&account_id(), "e1", &attachments)
        .unwrap();
    let thread = Thread {
        account: account_id(),
        remote_id: "t1".to_owned(),
        emails: vec!["e1".to_owned(), "e0".to_owned()],
    };
    cache.upsert_thread(&thread).unwrap();

    assert_eq!(cache.attachments(&account_id(), "e1").unwrap(), attachments);
    assert_eq!(cache.thread(&account_id(), "t1").unwrap(), Some(thread));
    cache
        .upsert_thread(&Thread {
            account: account_id(),
            remote_id: "t1".to_owned(),
            emails: Vec::new(),
        })
        .unwrap();
    assert_eq!(cache.thread(&account_id(), "t1").unwrap(), None);
}

#[test]
fn removing_an_email_or_account_removes_what_belongs_to_it() {
    let mut cache = cache_with_account();
    cache
        .upsert_emails(&[
            email("e1", "2026-12-08T09:30:00Z", &["m1"]),
            email("e2", "2026-12-08T09:31:00Z", &["m1"]),
        ])
        .unwrap();
    cache
        .set_attachments(
            &account_id(),
            "e1",
            &[Attachment {
                remote_id: "b1".to_owned(),
                name: None,
                media_type: "text/plain".to_owned(),
                size: 1,
                inline: false,
            }],
        )
        .unwrap();
    cache.set_sync_state(&account_id(), "Email", "s1").unwrap();

    cache
        .remove_emails(&account_id(), &["e1".to_owned()])
        .unwrap();
    assert!(cache.attachments(&account_id(), "e1").unwrap().is_empty());
    assert_eq!(
        cache
            .emails_in_mailbox(&account_id(), "m1", 0, 50)
            .unwrap()
            .len(),
        1
    );

    cache.remove_account(&account_id()).unwrap();
    assert!(cache.accounts().unwrap().is_empty());
    assert_eq!(cache.email(&account_id(), "e2").unwrap(), None);
    assert_eq!(cache.sync_state(&account_id(), "Email").unwrap(), None);
    let leftover: i64 = cache
        .conn
        .query_row(
            "SELECT (SELECT count(*) FROM email_mailbox) + (SELECT count(*) FROM email_address)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(leftover, 0);
}

#[test]
fn upgrades_a_cache_from_schema_version_1() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(MIGRATIONS[0]).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute(
        "INSERT INTO account (id, provider, remote_id, name) VALUES ('a', 'jmap', 'r', 'n')",
        [],
    )
    .unwrap();

    let cache = Cache::init(conn).unwrap();

    assert_eq!(cache.schema_version().unwrap(), MIGRATIONS.len());
    let upgraded = &cache.accounts().unwrap()[0];
    assert_eq!(upgraded.server, "");
    assert_eq!(upgraded.provider, "dockpost.jmap");
    assert!(upgraded.uses("mail.store"));
}

#[test]
fn removes_all_emails_of_an_account_only() {
    let mut cache = cache_with_account();
    cache
        .upsert_emails(&[email("e1", "2026-12-08T09:30:00Z", &["m1"])])
        .unwrap();

    cache.remove_all_emails(&account_id()).unwrap();
    cache
        .remove_all_emails(&AccountId("other".to_owned()))
        .unwrap();

    assert_eq!(cache.email(&account_id(), "e1").unwrap(), None);
    assert_eq!(cache.accounts().unwrap().len(), 1);
}

#[test]
fn remembers_senders_allowed_remote_content_until_the_account_goes() {
    let cache = cache_with_account();
    assert!(
        !cache
            .remote_content_allowed(&account_id(), "joe@example.com")
            .unwrap()
    );

    cache
        .allow_remote_content(&account_id(), "joe@example.com")
        .unwrap();
    cache
        .allow_remote_content(&account_id(), "joe@example.com")
        .unwrap();

    assert!(
        cache
            .remote_content_allowed(&account_id(), "Joe@Example.com")
            .unwrap()
    );
    assert!(
        !cache
            .remote_content_allowed(&account_id(), "bob@example.com")
            .unwrap()
    );
    cache.remove_account(&account_id()).unwrap();
    assert!(
        !cache
            .remote_content_allowed(&account_id(), "joe@example.com")
            .unwrap()
    );
}

#[test]
fn keeps_each_add_on_s_values_apart() {
    let cache = Cache::open_in_memory().unwrap();

    cache
        .set_addon_value("org.example.a", "k", Some("1"))
        .unwrap();
    cache
        .set_addon_value("org.example.a", "k", Some("[2]"))
        .unwrap();
    cache
        .set_addon_value("org.example.b", "k", Some("3"))
        .unwrap();

    assert_eq!(
        cache.addon_value("org.example.a", "k").unwrap().as_deref(),
        Some("[2]")
    );
    assert_eq!(cache.addon_usage("org.example.a").unwrap(), (1, 3));
    cache.set_addon_value("org.example.a", "k", None).unwrap();
    assert_eq!(cache.addon_value("org.example.a", "k").unwrap(), None);
    assert_eq!(
        cache.addon_value("org.example.b", "k").unwrap().as_deref(),
        Some("3")
    );
}

#[test]
fn keeps_drafts_and_knows_when_the_server_copy_is_current() {
    let cache = cache_with_account();
    let draft = Draft {
        id: "d1".to_owned(),
        account: account_id(),
        message: "{}".to_owned(),
        remote_id: None,
        saved: false,
        updated_at_ms: 1,
    };
    cache.put_draft(&draft).unwrap();
    cache
        .put_draft(&Draft {
            updated_at_ms: 2,
            ..draft.clone()
        })
        .unwrap();

    cache.draft_saved(&account_id(), "d1", 1, "stale").unwrap();
    let edited = cache.draft(&account_id(), "d1").unwrap().unwrap();
    cache.draft_saved(&account_id(), "d1", 2, "m2").unwrap();
    let saved = cache.draft(&account_id(), "d1").unwrap().unwrap();

    assert!(!edited.saved);
    assert!(saved.saved);
    assert_eq!(saved.remote_id.as_deref(), Some("m2"));
    cache.remove_draft(&account_id(), "d1").unwrap();
    assert!(cache.drafts(&account_id()).unwrap().is_empty());
}

#[test]
fn files_move_with_their_message_and_go_with_it() {
    let cache = cache_with_account();
    let account = account_id();
    for id in ["d1", "d2"] {
        cache
            .put_draft(&Draft {
                id: id.to_owned(),
                account: account.clone(),
                message: "{}".to_owned(),
                remote_id: None,
                saved: false,
                updated_at_ms: 1,
            })
            .unwrap();
    }
    let names = |holder| -> Vec<String> {
        let files = cache.files(holder).unwrap();
        files.into_iter().map(|f| f.name).collect()
    };
    let (d1, d2) = (Holder::Draft(&account, "d1"), Holder::Draft(&account, "d2"));
    cache
        .add_file(&account, "d1", "a.txt", "text/plain", b"0123456789")
        .unwrap();
    cache
        .add_file(&account, "d1", "b.txt", "text/plain", b"")
        .unwrap();
    let files = cache.files(d1).unwrap();

    assert_eq!(files[0].size, 10);
    assert_eq!(cache.file_bytes(files[0].id, 2, 5).unwrap(), b"234");
    assert_eq!(cache.file_bytes(files[1].id, 0, 0).unwrap(), b"");

    cache.remove_file(&account, "d2", files[1].id).unwrap();
    assert_eq!(names(d1), ["a.txt", "b.txt"], "only its own draft's");
    cache.remove_file(&account, "d1", files[1].id).unwrap();
    cache.move_files(d1, d2).unwrap();
    let entry = cache.enqueue(&account, "send", "{}").unwrap();
    cache.move_files(d2, Holder::Outbox(entry)).unwrap();
    cache.remove_draft(&account, "d1").unwrap();
    cache.remove_draft(&account, "d2").unwrap();
    assert_eq!(names(Holder::Outbox(entry)), ["a.txt"]);
    cache.dequeue(entry).unwrap();
    assert!(cache.file_bytes(files[0].id, 0, 1).is_err(), "it is gone");
}

#[test]
fn replays_the_outbox_in_order_and_parks_refused_entries() {
    let cache = cache_with_account();
    let first = cache.enqueue(&account_id(), "update", "1").unwrap();
    let second = cache.enqueue(&account_id(), "send", "2").unwrap();

    cache.attempt_failed(second, "refused", true).unwrap();
    cache.dequeue(first).unwrap();
    let parked = cache.outbox(&account_id()).unwrap();
    cache.retry(second, "3").unwrap();

    assert_eq!(parked.len(), 1);
    assert!(parked[0].failed);
    assert_eq!(
        (parked[0].attempts, parked[0].error.as_deref()),
        (1, Some("refused"))
    );
    let retried = &cache.outbox(&account_id()).unwrap()[0];
    assert_eq!((retried.failed, retried.payload.as_str()), (false, "3"));
}

const KEY: [u8; 32] = [7; 32];

fn temp_path(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dockpost-cache-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cache.db");
    remove(&path).unwrap();
    path
}

fn file_contains(path: &Path, needle: &str) -> bool {
    let bytes = std::fs::read(path).unwrap();
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn the_cache_file_is_unreadable_without_its_key() {
    let path = temp_path("encrypted");
    let mut cache = Cache::open(&path, &KEY).unwrap();
    cache.upsert_account(&account()).unwrap();
    cache
        .conn
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(cache);

    assert!(!file_contains(&path, "jane@example.com"));
    assert!(readable(Connection::open(&path).unwrap()).is_err());
    assert_eq!(
        Cache::open(&path, &KEY).unwrap().accounts().unwrap(),
        [account()]
    );
}

#[test]
fn a_plain_cache_is_encrypted_and_keeps_its_contents() {
    let path = temp_path("plain");
    let mut plain = Cache::init(Connection::open(&path).unwrap()).unwrap();
    plain.upsert_account(&account()).unwrap();
    drop(plain);
    assert!(file_contains(&path, "jane@example.com"));

    let cache = Cache::open(&path, &KEY).unwrap();

    assert_eq!(cache.accounts().unwrap(), [account()]);
    assert_eq!(cache.schema_version().unwrap(), MIGRATIONS.len());
    drop(cache);
    assert!(!file_contains(&path, "jane@example.com"));
}

#[test]
fn a_lost_key_starts_an_empty_cache() {
    let path = temp_path("lost");
    let mut cache = Cache::open(&path, &KEY).unwrap();
    cache.upsert_account(&account()).unwrap();
    drop(cache);

    let cache = Cache::open(&path, &[8; 32]).unwrap();

    assert!(cache.accounts().unwrap().is_empty());
    assert_eq!(cache.schema_version().unwrap(), MIGRATIONS.len());
}

fn calendar(id: &str) -> Calendar {
    Calendar {
        account: account_id(),
        remote_id: id.to_owned(),
        name: id.to_owned(),
        color: None,
        is_default: id == "personal",
        read_only: false,
    }
}

fn event(id: &str, calendar: &str, time: EventTime) -> Event {
    Event {
        account: account_id(),
        remote_id: id.to_owned(),
        calendar: calendar.to_owned(),
        series: None,
        title: id.to_owned(),
        location: String::new(),
        description: String::new(),
        time,
        time_zone: None,
        busy: true,
    }
}

#[test]
fn keeps_all_day_events_by_date_and_drops_the_events_of_a_removed_calendar() {
    let mut cache = cache_with_account();
    let day = |text: &str| text.parse::<Date>().unwrap();
    let at = |text: &str| text.parse::<Timestamp>().unwrap();
    let holiday = EventTime::AllDay {
        start: day("2026-12-24"),
        end: day("2026-12-27"),
    };
    let meeting = EventTime::Timed {
        start: at("2026-12-23T09:00:00Z"),
        end: at("2026-12-23T10:00:00Z"),
    };
    cache
        .replace_calendars(&account_id(), &[calendar("personal"), calendar("work")])
        .unwrap();
    cache
        .upsert_events(&[
            event("holiday", "personal", holiday),
            event("meeting", "work", meeting),
        ])
        .unwrap();

    let christmas = cache
        .events_between(
            &account_id(),
            at("2026-12-26T00:00:00+01:00"),
            at("2026-12-27T00:00:00+01:00"),
        )
        .unwrap();
    cache
        .replace_calendars(&account_id(), &[calendar("personal")])
        .unwrap();

    assert_eq!(christmas.len(), 1);
    assert_eq!(christmas[0].time, holiday);
    assert_eq!(cache.calendars(&account_id()).unwrap().len(), 1);
    assert_eq!(cache.event(&account_id(), "meeting").unwrap(), None);
    assert!(cache.event(&account_id(), "holiday").unwrap().is_some());
}

fn task(id: &str, list: &str, due: Option<&str>, done: bool) -> Task {
    Task {
        account: account_id(),
        remote_id: id.to_owned(),
        list: list.to_owned(),
        title: id.to_owned(),
        notes: String::new(),
        due: due.map(|d| d.parse().unwrap()),
        done,
        important: false,
    }
}

#[test]
fn lists_open_tasks_by_due_day_and_drops_the_tasks_of_a_removed_list() {
    let mut cache = cache_with_account();
    let list = |id: &str| TaskList {
        account: account_id(),
        remote_id: id.to_owned(),
        name: id.to_owned(),
        is_default: id == "tasks",
    };
    cache
        .replace_task_lists(&account_id(), &[list("tasks"), list("groceries")])
        .unwrap();
    cache
        .upsert_tasks(&[
            task("later", "tasks", None, false),
            task("tomorrow", "tasks", Some("2026-12-15"), false),
            task("today", "tasks", Some("2026-12-14"), false),
            task("done", "tasks", Some("2026-12-01"), true),
            task("milk", "groceries", None, false),
        ])
        .unwrap();

    let open: Vec<_> = cache
        .tasks(&account_id(), false)
        .unwrap()
        .into_iter()
        .map(|t| t.remote_id)
        .collect();
    cache
        .replace_task_lists(&account_id(), &[list("tasks")])
        .unwrap();

    assert_eq!(open, ["today", "tomorrow", "later", "milk"]);
    assert_eq!(cache.tasks(&account_id(), true).unwrap().len(), 4);
    assert_eq!(cache.task(&account_id(), "milk").unwrap(), None);
    assert_eq!(
        cache.task(&account_id(), "today").unwrap().unwrap().due,
        Some("2026-12-14".parse().unwrap())
    );
}

fn words_only(words: &[&str]) -> EmailQuery {
    EmailQuery {
        words: words.iter().map(|w| w.to_string()).collect(),
        ..EmailQuery::default()
    }
}

#[test]
fn finds_emails_by_sender_folder_date_and_attachment() {
    let mut cache = cache_with_account();
    let mut from_maria = email("maria", "2026-12-01T10:00:00Z", &["inbox"]);
    from_maria.from[0].name = Some("Maria Lopez".to_owned());
    from_maria.subject = "Hello".to_owned();
    from_maria.has_attachment = true;
    let mut about_maria = email("about", "2026-12-02T10:00:00Z", &["archive"]);
    about_maria.subject = "Maria's budget".to_owned();
    cache.upsert_emails(&[from_maria, about_maria]).unwrap();
    let file = Attachment {
        remote_id: "1".to_owned(),
        name: Some("Budget-2026.pdf".to_owned()),
        media_type: "application/pdf".to_owned(),
        size: 4,
        inline: false,
    };
    cache
        .set_attachments(&account_id(), "maria", &[file])
        .unwrap();
    let find = |query: EmailQuery| -> Vec<String> {
        let found = cache.search_emails(&query, &[account_id()], 10).unwrap();
        assert!(found.iter().all(|e| query.fits(e)));
        found.into_iter().map(|e| e.remote_id).collect()
    };
    let all = EmailQuery::default;
    let maria = || vec!["maria".to_owned()];

    assert_eq!(find(words_only(&["maria"])), ["about", "maria"]);
    assert_eq!(
        find(EmailQuery {
            from: maria(),
            ..all()
        }),
        ["maria"]
    );
    assert_eq!(
        find(EmailQuery {
            subject: maria(),
            ..all()
        }),
        ["about"]
    );
    assert!(
        find(EmailQuery {
            to: maria(),
            ..all()
        })
        .is_empty()
    );
    assert_eq!(
        find(EmailQuery {
            has_attachment: true,
            ..all()
        }),
        ["maria"]
    );
    let inbox = Some(vec![(account_id(), "inbox".to_owned())]);
    assert_eq!(
        find(EmailQuery {
            mailboxes: inbox,
            words: maria(),
            ..all()
        }),
        ["maria"]
    );
    assert!(
        find(EmailQuery {
            mailboxes: Some(Vec::new()),
            ..all()
        })
        .is_empty()
    );
    let noon = "2026-12-01T12:00:00Z".parse().ok();
    assert_eq!(
        find(EmailQuery {
            since: noon,
            ..all()
        }),
        ["about"]
    );
    assert_eq!(
        find(EmailQuery {
            before: noon,
            ..all()
        }),
        ["maria"]
    );
    assert_eq!(
        find(words_only(&["budget-2026"])),
        ["maria"],
        "a file's name"
    );
    assert!(
        cache
            .search_emails(&all(), &[account_id()], 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn finds_emails_by_every_word_in_subject_preview_or_addresses() {
    let mut cache = cache_with_account();
    let mut invoice = email("m1", "2026-12-01T10:00:00Z", &["inbox"]);
    invoice.subject = "Invoice 100% paid, über Nacht. Grüße".to_owned();
    cache
        .upsert_emails(&[invoice, email("m2", "2026-12-02T10:00:00Z", &["inbox"])])
        .unwrap();
    let ids = |words: &[&str], accounts: &[AccountId]| -> Vec<String> {
        cache
            .search_emails(&words_only(words), accounts, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.remote_id)
            .collect()
    };
    let mine = [account_id()];

    assert_eq!(ids(&["noon"], &mine), ["m2", "m1"], "newest first");
    assert_eq!(
        ids(&["INVOICE", "bloggs"], &mine),
        ["m1"],
        "every word, any case, sender's name"
    );
    assert_eq!(ids(&["team@example"], &mine), ["m2", "m1"], "a recipient");
    assert_eq!(ids(&["100%"], &mine), ["m1"]);
    assert_eq!(
        ids(&["ÜBER"], &mine),
        ["m1"],
        "Unicode letters ignore case too"
    );
    assert_eq!(ids(&["grüsse"], &mine), ["m1"], "ss finds ß");
    assert_eq!(ids(&["GRÜẞE"], &mine), ["m1"], "ẞ finds ß");
    assert!(
        ids(&["0%p"], &mine).is_empty(),
        "% is a character, not a wildcard"
    );
    assert!(ids(&["noon"], &[AccountId("other".to_owned())]).is_empty());
    let found = cache
        .search_emails(&words_only(&["invoice"]), &mine, 10)
        .unwrap();
    assert_eq!(found[0].mailboxes, ["inbox"]);

    let titled = |id: &str, subject: &str, day: u32| {
        let mut email = email(id, &format!("2026-11-{day:02}T10:00:00Z"), &["inbox"]);
        email.subject = subject.to_owned();
        email
    };
    cache
        .upsert_emails(&[
            titled("exact", "Travel plans", 1),
            titled("phrase", "Re: travel plans", 2),
            titled("words", "Plans to travel", 3),
        ])
        .unwrap();
    let found = cache.search_emails(&words_only(&["travel", "plans"]), &mine, 10);
    let found: Vec<_> = found.unwrap().into_iter().map(|e| e.remote_id).collect();
    assert_eq!(
        found,
        ["exact", "phrase", "words"],
        "the subject itself first"
    );
}

#[test]
fn finds_one_occurrence_per_series_and_open_tasks_first() {
    let mut cache = cache_with_account();
    let at = |text: &str| text.parse::<Timestamp>().unwrap();
    let weekly = |id: &str, day: &str| {
        let mut e = event(
            id,
            "personal",
            EventTime::Timed {
                start: at(&format!("{day}T09:00:00Z")),
                end: at(&format!("{day}T10:00:00Z")),
            },
        );
        e.series = Some("standup".to_owned());
        e.title = "Standup".to_owned();
        e
    };
    let mut review = event(
        "review",
        "personal",
        EventTime::Timed {
            start: at("2026-11-02T09:00:00Z"),
            end: at("2026-11-02T10:00:00Z"),
        },
    );
    review.description = "standup notes".to_owned();
    cache
        .replace_calendars(&account_id(), &[calendar("personal")])
        .unwrap();
    cache
        .upsert_events(&[
            weekly("s1", "2026-12-07"),
            weekly("s2", "2026-12-14"),
            weekly("s3", "2026-12-21"),
            review,
        ])
        .unwrap();

    let events: Vec<_> = cache
        .search_events(
            &["standup"],
            &[account_id()],
            at("2026-12-12T00:00:00Z"),
            10,
        )
        .unwrap()
        .into_iter()
        .map(|e| e.remote_id)
        .collect();
    assert_eq!(
        events,
        ["s2", "review"],
        "the nearest occurrence, upcoming first"
    );

    cache
        .upsert_tasks(&[
            task("buy milk", "tasks", None, true),
            task("milk run", "tasks", None, false),
        ])
        .unwrap();
    let tasks: Vec<_> = cache
        .search_tasks(&["milk"], &[account_id()], 10)
        .unwrap()
        .into_iter()
        .map(|t| t.remote_id)
        .collect();
    assert_eq!(tasks, ["milk run", "buy milk"]);
}

#[test]
fn suggests_people_the_user_writes_to_before_others() {
    let mut cache = cache_with_account();
    let person = |name: Option<&str>, email: &str| Address {
        name: name.map(str::to_owned),
        email: email.to_owned(),
    };
    let mut newsletter = email("m1", "2026-12-03T10:00:00Z", &["inbox"]);
    newsletter.from = vec![person(Some("Joanna News"), "news@example.org")];
    let mut sent = email("m2", "2026-12-01T10:00:00Z", &["sent"]);
    sent.from = vec![person(None, "Jane@example.com")];
    sent.to = vec![person(None, "jo@example.net")];
    let mut answer = email("m3", "2026-11-01T10:00:00Z", &["inbox"]);
    answer.from = vec![person(Some("Jo Müller"), "JO@example.net")];
    cache.upsert_emails(&[newsletter, sent, answer]).unwrap();
    let people = |words: &[&str]| cache.people(words, &[account_id()], 8).unwrap();

    let jo = people(&["jo"]);

    assert_eq!(jo.len(), 2, "an address once, whatever its case");
    assert_eq!(
        jo[0].0.as_deref(),
        Some("Jo Müller"),
        "with the name it has"
    );
    assert_eq!(jo[0].1.to_lowercase(), "jo@example.net");
    assert_eq!(jo[1].1, "news@example.org");
    assert_eq!(people(&["MÜLLER"]).len(), 1);
    assert!(people(&[]).is_empty());
}

#[test]
fn keeps_bodies_while_their_email_is_there() {
    let mut cache = cache_with_account();
    let id = account_id();
    let mut draft = email("m3", "2026-12-03T10:00:00Z", &["inbox"]);
    draft.flags.draft = true;
    let old = email("m1", "2026-11-01T10:00:00Z", &["inbox"]);
    let new = email("m2", "2026-12-02T10:00:00Z", &["inbox"]);
    cache.upsert_emails(&[old, new.clone(), draft]).unwrap();
    let since: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
    let missing = |cache: &Cache| cache.emails_without_body(&id, since, 10).unwrap();
    assert_eq!(missing(&cache), ["m2"]);

    let body = Body {
        html: Some("<p>Grüße</p>".to_owned()),
        text: None,
    };
    for email in ["m1", "m2", "m3", "unknown"] {
        cache.put_body(&id, email, &body, "Grüße", since).unwrap();
    }

    assert!(missing(&cache).is_empty());
    assert_eq!(cache.body(&id, "m2").unwrap(), Some(body.clone()));
    assert_eq!(
        cache.body(&id, "m3").unwrap(),
        None,
        "a draft may still change"
    );
    let found = cache
        .search_emails(&words_only(&["GRÜSSE"]), &[account_id()], 10)
        .unwrap();
    assert_eq!(found.len(), 2);
    // A later sync of the email leaves its body alone; removing the email does not.
    cache.upsert_emails(&[new]).unwrap();
    assert_eq!(cache.body(&id, "m2").unwrap(), Some(body));
    cache.remove_emails(&id, &["m2".to_owned()]).unwrap();
    assert_eq!(cache.body(&id, "m2").unwrap(), None);
}

#[test]
fn an_all_day_event_reminds_at_midnight_wherever_the_user_is() {
    let mut cache = Cache::open_in_memory().unwrap();
    cache.upsert_account(&account()).unwrap();
    let day = EventTime::AllDay {
        start: "2027-01-05".parse().unwrap(),
        end: "2027-01-06".parse().unwrap(),
    };
    cache.upsert_events(&[event("fair", "c", day)]).unwrap();
    let reminders = [
        ("fair".to_owned(), vec![360, 10_080]),
        ("gone".to_owned(), vec![5]),
    ];
    cache.set_reminders(&account_id(), &reminders).unwrap();
    let reminds = |cache: &Cache, at: &str| {
        let at = at.parse().unwrap();
        !(cache.events_reminding(&account_id(), at, at).unwrap()).is_empty()
    };

    assert_eq!(
        cache.reminders(&account_id(), "fair").unwrap(),
        [360, 10_080]
    );
    // Six in the evening before, in Auckland and in Honolulu.
    assert!(reminds(&cache, "2027-01-04T05:00:00Z"));
    assert!(reminds(&cache, "2027-01-05T04:00:00Z"));
    assert!(!reminds(&cache, "2027-01-08T00:00:00Z"));

    cache.upsert_events(&[event("fair", "c", day)]).unwrap();
    assert!(cache.reminders(&account_id(), "fair").unwrap().is_empty());
}

#[test]
fn finds_contacts_and_suggests_them_by_name_company_and_address() {
    let mut cache = cache_with_account();
    let book = |id: &str| AddressBook {
        account: account_id(),
        remote_id: id.to_owned(),
        name: id.to_owned(),
        is_default: false,
        read_only: false,
    };
    let contact = |id: &str, book: &str, name: &str, emails: &[&str]| Contact {
        account: account_id(),
        remote_id: id.to_owned(),
        book: book.to_owned(),
        person: dockpost_model::Person {
            name: name.to_owned(),
            company: "Example GmbH".to_owned(),
            emails: (emails.iter())
                .map(|value| dockpost_model::Entry {
                    id: "hidden".to_owned(),
                    value: (*value).to_owned(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
        more: false,
    };
    let mine = [account_id()];
    cache
        .replace_address_books(&account_id(), &[book("own"), book("team")])
        .unwrap();
    cache
        .upsert_contacts(&[
            contact(
                "1",
                "own",
                "Zoë Über",
                &["zoe@example.com", "zoe@home.example"],
            ),
            contact("2", "team", "ada Bloggs", &["ada@example.com"]),
            contact("3", "own", "Nobody", &[]),
        ])
        .unwrap();
    let ids = |words: &[&str]| -> Vec<String> {
        let found = cache.search_contacts(words, &mine, 10).unwrap();
        found.into_iter().map(|c| c.remote_id).collect()
    };

    assert_eq!(ids(&["über"]), ["1"]);
    assert_eq!(ids(&["example"]), ["2", "3", "1"], "by name, any case");
    assert!(ids(&["hidden"]).is_empty(), "no IDs");
    let people = |words: &[&str]| cache.people_in_contacts(words, &mine, 10).unwrap();
    assert_eq!(people(&["zoë"]).len(), 2, "both addresses");
    assert_eq!(people(&["gmbh", "ada"])[0].1, "ada@example.com");

    cache
        .replace_address_books(&account_id(), &[book("own")])
        .unwrap();
    let left = cache.contacts(&account_id()).unwrap();
    assert_eq!(left.len(), 2, "a book takes its contacts with it");
}

#[test]
fn frequent_senders_are_those_the_user_never_wrote_to() {
    let mut cache = cache_with_account();
    let from = |id: &str, day: u32, address: &str| {
        let mut e = email(id, &format!("2026-12-{day:02}T10:00:00Z"), &["inbox"]);
        e.from[0].email = address.to_owned();
        e
    };
    let mut answer = from("sent", 9, "jane@example.com");
    answer.to = vec![Address {
        name: None,
        email: "friend@example.com".to_owned(),
    }];
    cache
        .upsert_emails(&[
            from("n1", 1, "News@example.com"),
            from("n2", 5, "news@example.com"),
            from("o1", 2, "once@example.com"),
            from("f1", 3, "friend@example.com"),
            from("f2", 4, "friend@example.com"),
            answer,
        ])
        .unwrap();
    let senders = |cache: &Cache| {
        let since = "2026-01-01T00:00:00Z".parse().unwrap();
        cache.frequent_senders(&account_id(), since).unwrap()
    };

    let found = senders(&cache);
    assert_eq!(found.len(), 1);
    let news = &found[0];
    assert_eq!((news.address.as_str(), news.count), ("news@example.com", 2));
    assert_eq!((news.email.as_str(), news.offers), ("n2", None));

    cache.put_newsletter(&account_id(), news, true).unwrap();
    assert!(senders(&cache)[0].current);
    cache
        .upsert_emails(&[from("n3", 6, "news@example.com")])
        .unwrap();
    let news = &senders(&cache)[0];
    assert_eq!(
        (news.offers, news.current),
        (Some(true), false),
        "asked again"
    );
}
