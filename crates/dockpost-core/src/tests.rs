use std::collections::{HashMap, VecDeque};
use std::sync::Once;

use super::*;
use dockpost_model::{Email, Role, Timestamp};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

const PASSWORD: &str = "correct horse battery staple";

/// Serves canned responses by "METHOD url" and records what was sent. A route answers
/// with its responses in turn and repeats the last one; `listen` streams its body by line.
/// A route without a query answers a URL with one that has no route of its own.
#[derive(Default)]
struct FakeServer {
    routes: Mutex<HashMap<String, VecDeque<HttpResponse>>>,
    log: Mutex<Vec<(String, Option<String>)>>,
    headers: Mutex<Vec<Vec<(String, String)>>>,
    bodies: Mutex<Vec<String>>,
    /// Servers that are no HTTP, by host and port: what each hears, and what it says to that.
    /// Every connection starts over. TLS is a line of its own, `TLS <host>`.
    scripts: HashMap<String, Script>,
    heard: Arc<Mutex<Vec<String>>>,
    /// Who holds this keeps the server from answering.
    busy: tokio::sync::Mutex<()>,
}

type Script = &'static [(&'static str, &'static str)];

impl FakeServer {
    fn script(mut self, address: &str, script: Script) -> Self {
        self.scripts.insert(address.to_owned(), script);
        self
    }

    fn route(self, key: &str, status: u16, location: Option<&str>, body: &str) -> Self {
        let response = HttpResponse {
            status,
            location: location.map(str::to_owned),
            headers: location
                .map(|l| vec![("location".to_owned(), l.to_owned())])
                .unwrap_or_default(),
            body: body.to_owned(),
        };
        self.routes
            .lock()
            .unwrap()
            .entry(key.to_owned())
            .or_default()
            .push_back(response);
        self
    }

    /// Answers `key` with these bodies from now on.
    fn answer(&self, key: &str, bodies: &[&str]) {
        let route = |server: Self, body: &&str| server.route(key, 200, None, body);
        let answers = bodies.iter().fold(Self::default(), route);
        let answers = answers.routes.into_inner().unwrap();
        self.routes.lock().unwrap().extend(answers);
    }

    fn requests(&self) -> Vec<(String, Option<String>)> {
        self.log.lock().unwrap().clone()
    }

    fn respond(&self, request: HttpRequest) -> HttpResponse {
        let key = format!("{} {}", request.method.as_str(), request.url);
        self.headers.lock().unwrap().push(request.headers.clone());
        let body = match &request.body {
            Some(Body::Json(body) | Body::Form(body)) => Some(body.clone()),
            Some(Body::Upload(bytes)) => Some(String::from_utf8_lossy(bytes).into_owned()),
            None => None,
        };
        self.bodies.lock().unwrap().extend(body);
        self.log
            .lock()
            .unwrap()
            .push((key.clone(), request.authorization));
        let mut routes = self.routes.lock().unwrap();
        let not_found = HttpResponse {
            status: 404,
            location: None,
            headers: Vec::new(),
            body: String::new(),
        };
        let key = match key.split_once('?') {
            Some((bare, _)) if !routes.contains_key(&key) => bare.to_owned(),
            _ => key,
        };
        match routes.get_mut(&key) {
            Some(queue) if queue.len() > 1 => queue.pop_front().unwrap(),
            Some(queue) => queue.front().cloned().unwrap_or(not_found),
            None => not_found,
        }
    }
}

impl Transport for FakeServer {
    /// A server that hears something its script does not expect closes the connection.
    async fn connect(&self, host: &str, port: u16) -> Result<Socket, HttpError> {
        let script = *self
            .scripts
            .get(&format!("{host}:{port}"))
            .ok_or_else(|| HttpError("connection refused".to_owned()))?;
        let (ours, theirs) = tokio::io::duplex(64 << 10);
        let heard = Arc::clone(&self.heard);
        tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(theirs);
            let mut lines = BufReader::new(read).lines();
            for (expected, answer) in script {
                if !expected.is_empty() {
                    let Ok(Some(line)) = lines.next_line().await else {
                        return;
                    };
                    heard.lock().unwrap().push(line.clone());
                    if line != *expected {
                        return;
                    }
                }
                write.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        Ok(Box::new(ours))
    }

    async fn secure(&self, mut socket: Socket, host: &str) -> Result<Socket, HttpError> {
        let line = format!("TLS {host}\n");
        socket.write_all(line.as_bytes()).await.unwrap();
        Ok(socket)
    }

    /// A route answering status 0 stands for a connection lost before the answer came.
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        let response = self.respond(request);
        drop(self.busy.lock().await);
        if response.status == 0 {
            return Err(HttpError("connection reset".to_owned()));
        }
        Ok(response)
    }

    async fn listen(
        &self,
        request: HttpRequest,
        on_line: &mut (dyn FnMut(&str) + Send),
    ) -> Result<u16, HttpError> {
        let response = self.respond(request);
        if response.status != 200 {
            return Ok(response.status);
        }
        on_line("");
        response.body.split('\n').for_each(on_line);
        match response.location.as_deref() {
            Some("lost") => Err(HttpError("connection reset".to_owned())),
            _ => Ok(response.status),
        }
    }
}

/// A JMAP API response with the given method responses, numbered c0, c1, … in order.
fn jmap(responses: &[serde_json::Value]) -> String {
    let responses: Vec<_> = responses
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let (name, arguments) = (r[0].clone(), r[1].clone());
            serde_json::json!([name, arguments, format!("c{i}")])
        })
        .collect();
    serde_json::json!({ "methodResponses": responses, "sessionState": "s1" }).to_string()
}

fn mock_keychain() {
    static INIT: Once = Once::new();
    INIT.call_once(|| keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap()));
}

/// The JMAP provider's add-on ID.
const JMAP: &str = "dockpost.jmap";

fn session(host: &str) -> String {
    serde_json::json!({
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "accounts": {
            "A13824": {
                "name": "jane@example.com", "isPersonal": true,
                "isReadOnly": false, "accountCapabilities": { "urn:ietf:params:jmap:mail": {} }
            }
        },
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A13824" },
        "username": "jane@example.com",
        "apiUrl": format!("https://{host}/jmap/"),
        "downloadUrl": "", "uploadUrl": "", "eventSourceUrl": "", "state": "s1"
    })
    .to_string()
}

/// A server whose well-known URL redirects to the session on the same host.
fn server(host: &str) -> FakeServer {
    FakeServer::default()
        .route(
            &format!("GET https://{host}/.well-known/jmap"),
            307,
            Some("/jmap/session"),
            "",
        )
        .route(
            &format!("GET https://{host}/jmap/session"),
            200,
            None,
            &session(host),
        )
}

fn core(server: FakeServer) -> Core<FakeServer> {
    mock_keychain();
    Core::new(Cache::open_in_memory().unwrap(), server)
        .with_dev_providers()
        .unwrap()
}

#[tokio::test]
async fn adds_an_account_and_keeps_the_password_in_the_keychain_only() {
    mock_keychain();
    let dir = std::env::temp_dir().join(format!("dockpost-core-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let core = Core::new(
        Cache::open(&dir.join("cache.db"), &cache_key().unwrap()).unwrap(),
        server("add.example.com"),
    )
    .with_dev_providers()
    .unwrap();

    let account = core
        .add_account(
            JMAP,
            "add.example.com",
            " jane@example.com ",
            Secret::new(PASSWORD),
        )
        .await
        .unwrap();

    assert_eq!(account.id.0, "dockpost.jmap:https://add.example.com:A13824");
    assert_eq!(account.server, "https://add.example.com/jmap/session");
    assert_eq!(core.accounts().unwrap(), std::slice::from_ref(&account));
    assert_eq!(
        secrets::load(&account.id).unwrap(),
        Credentials::Basic {
            username: "jane@example.com".to_owned(),
            password: Secret::new(PASSWORD),
            servers: Vec::new(),
            address: String::new(),
        }
    );
    drop(core);
    for file in std::fs::read_dir(&dir).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(PASSWORD), "the password reached the cache");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn never_sends_credentials_to_another_origin() {
    let core = core(FakeServer::default().route(
        "GET https://example.com/.well-known/jmap",
        301,
        Some("https://mail.example.com/jmap/session"),
        "",
    ));

    let error = core
        .add_account(JMAP, "example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap_err();

    assert!(
        matches!(&error, Error::CrossOriginRedirect(to) if to == "https://mail.example.com/jmap/session")
    );
    assert_eq!(core.http.requests().len(), 1);
}

#[tokio::test]
async fn treats_an_anonymous_session_as_a_rejected_sign_in() {
    let anonymous =
        session("anon.example.com").replace(r#""username":"jane@example.com""#, r#""username":"""#);
    let core = core(FakeServer::default().route(
        "GET https://anon.example.com/.well-known/jmap",
        200,
        None,
        &anonymous,
    ));

    let error = core
        .add_account(JMAP, "anon.example.com", "jane", Secret::new("wrong"))
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Unauthorized));
    assert_eq!(ErrorInfo::from(&error).code, "unauthorized");
    assert!(core.accounts().unwrap().is_empty());
}

#[tokio::test]
async fn refuses_plain_http_except_on_loopback() {
    let core = core(FakeServer::default());

    let error = core
        .add_account(
            JMAP,
            "http://mail.example.com",
            "jane",
            Secret::new(PASSWORD),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, Error::InsecureServer(_)));
    let info = ErrorInfo::from(&error);
    assert_eq!(info.code, "insecure-server");
    assert_eq!(info.message, error.to_string());
    assert!(info.values["server"].starts_with("http://"));
    assert!(core.http.requests().is_empty());
    assert!(server_url("http://localhost:8080").is_ok());
    assert!(server_url("http://127.0.0.1").is_ok());
    assert!(server_url("https://user:pw@mail.example.com").is_err());
}

#[tokio::test]
async fn stores_nothing_when_the_server_rejects_the_password() {
    let core = core(FakeServer::default().route(
        "GET https://reject.example.com/.well-known/jmap",
        401,
        None,
        "",
    ));

    let error = core
        .add_account(JMAP, "reject.example.com", "jane", Secret::new("wrong"))
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Unauthorized));
    assert!(core.accounts().unwrap().is_empty());
    let id = AccountId("jmap:https://reject.example.com:A13824".to_owned());
    assert!(matches!(secrets::load(&id), Err(Error::MissingCredentials)));
}

#[tokio::test]
async fn syncs_mailboxes_with_the_stored_credentials() {
    let mailboxes = jmap(&[
        serde_json::json!(["Mailbox/get", {
            "accountId": "A13824", "state": "m1", "notFound": [],
            "list": [{
                "id": "inbox-id", "name": "Inbox", "parentId": null, "role": "inbox",
                "sortOrder": 1, "totalEmails": 2, "unreadEmails": 1,
                "totalThreads": 2, "unreadThreads": 1
            }]
        }]),
        query(&[]),
        emails("e1", &[]),
    ]);
    let core = core(server("refresh.example.com").route(
        "POST https://refresh.example.com/jmap/",
        200,
        None,
        &mailboxes,
    ));
    let account = core
        .add_account(JMAP, "refresh.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();

    core.sync_account(&account.id).await.unwrap();
    let refreshed = core.mailboxes(&account.id).unwrap();

    assert_eq!(refreshed[0].name, "Inbox");
    assert_eq!(core.cache().mailboxes(&account.id).unwrap(), refreshed);
    assert_eq!(
        core.cache()
            .sync_state(&account.id, "Mailbox")
            .unwrap()
            .as_deref(),
        Some("m1")
    );
    let (last, authorization) = core.http.requests().pop().unwrap();
    assert_eq!(last, "POST https://refresh.example.com/jmap/");
    assert_eq!(
        authorization,
        Some(
            Credentials::Basic {
                username: "jane".to_owned(),
                password: Secret::new(PASSWORD),
                servers: Vec::new(),
                address: String::new(),
            }
            .authorization()
        )
    );
}

#[tokio::test]
async fn removing_an_account_deletes_its_credentials_and_cache() {
    let core = core(server("remove.example.com"));
    let account = core
        .add_account(JMAP, "remove.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();

    core.remove_account(&account.id).await.unwrap();

    assert!(core.accounts().unwrap().is_empty());
    assert!(matches!(
        secrets::load(&account.id),
        Err(Error::MissingCredentials)
    ));
    assert!(matches!(
        core.sync_account(&account.id).await,
        Err(Error::UnknownAccount(_))
    ));
}

const METADATA: &str = r#"{
    "issuer": "https://id.example.com",
    "authorization_endpoint": "https://id.example.com/authorize",
    "token_endpoint": "https://id.example.com/token",
    "registration_endpoint": "https://id.example.com/register",
    "revocation_endpoint": "https://id.example.com/revoke",
    "scopes_supported": ["openid", "email", "offline_access", "groups"]
}"#;

/// Plays the browser: reads the authorization URL and returns to the loopback redirect.
fn browser(code: &'static str) -> impl FnOnce(&Url) -> Result<(), String> {
    browser_for(code, "registered-client", "openid email offline_access")
}

/// A browser that checks the authorization URL names `client` and asks for `scope`.
fn browser_for(
    code: &'static str,
    client: &'static str,
    scope: &'static str,
) -> impl FnOnce(&Url) -> Result<(), String> {
    move |url: &Url| {
        let param = |name: &str| {
            url.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
                .unwrap()
        };
        assert_eq!(param("client_id"), client);
        assert_eq!(param("code_challenge_method"), "S256");
        assert_eq!(param("scope"), scope);
        assert_eq!(param("prompt"), "select_account");
        let redirect = Url::parse(&param("redirect_uri")).unwrap();
        let state = param("state");
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream =
                tokio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap()))
                    .await
                    .unwrap();
            let request = format!("GET /callback?code={code}&state={state} HTTP/1.1\r\n\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut page = String::new();
            stream.read_to_string(&mut page).await.unwrap();
        });
        Ok(())
    }
}

fn oauth_server(host: &str) -> FakeServer {
    server(host)
        .route(
            "GET https://id.example.com/.well-known/oauth-authorization-server",
            200,
            None,
            METADATA,
        )
        .route(
            "POST https://id.example.com/register",
            201,
            None,
            r#"{"client_id":"registered-client"}"#,
        )
        .route(
            "POST https://id.example.com/token",
            200,
            None,
            r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600,"token_type":"Bearer"}"#,
        )
}

#[tokio::test]
async fn signs_in_with_oauth_through_an_identity_provider() {
    let core = core(oauth_server("oauth.example.com"));
    let provider = OAuthProvider {
        issuer: Some("https://id.example.com".to_owned()),
        ..OAuthProvider::default()
    };

    let account = core
        .add_account_with_oauth(JMAP, "oauth.example.com", &provider, browser("the-code"))
        .await
        .unwrap();

    let Credentials::OAuth {
        client_id,
        access_token,
        refresh_token,
        expires_at,
        ..
    } = secrets::load(&account.id).unwrap()
    else {
        panic!("expected OAuth credentials");
    };
    assert_eq!(client_id, "registered-client");
    assert_eq!(access_token.expose(), "at-1");
    assert_eq!(refresh_token.unwrap().expose(), "rt-1");
    assert!(expires_at.unwrap() > oauth::now());

    let token_form = core.http.bodies.lock().unwrap()[1].clone();
    assert!(token_form.contains("grant_type=authorization_code"));
    assert!(token_form.contains("code=the-code"));
    assert!(token_form.contains("code_verifier="));
    // The CalDAV probe for tasks follows the session, so the session is not the last request.
    let (_, authorization) = (core.http.requests().into_iter())
        .find(|(request, _)| request == "GET https://oauth.example.com/jmap/session")
        .unwrap();
    assert_eq!(authorization.as_deref(), Some("Bearer at-1"));
}

#[tokio::test]
async fn refreshes_an_expiring_token_and_revokes_it_on_removal() {
    let responses = jmap(&[mailboxes("m1", &[]), query(&[]), emails("e1", &[])]);
    let core = core(oauth_server("expiry.example.com").route(
        "POST https://expiry.example.com/jmap/",
        200,
        None,
        &responses,
    ));
    let account = core
        .add_account(JMAP, "expiry.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();
    secrets::store(
        &account.id,
        &Credentials::OAuth {
            client_id: "registered-client".to_owned(),
            token_endpoint: "https://id.example.com/token".to_owned(),
            revocation_endpoint: Some("https://id.example.com/revoke".to_owned()),
            access_token: Secret::new("expired"),
            refresh_token: Some(Secret::new("rt-0")),
            expires_at: Some(oauth::now()),
            scope: None,
            connections: Vec::new(),
            address: String::new(),
        },
    )
    .unwrap();

    core.sync_account(&account.id).await.unwrap();

    let requests = core.http.requests();
    let used: Vec<_> = requests.iter().filter_map(|(_, a)| a.as_deref()).collect();
    assert!(!used.contains(&"Bearer expired"));
    assert_eq!(used.last(), Some(&"Bearer at-1"));
    assert!(
        core.http
            .bodies
            .lock()
            .unwrap()
            .iter()
            .any(|b| b.contains("refresh_token=rt-0"))
    );
    let Credentials::OAuth { refresh_token, .. } = secrets::load(&account.id).unwrap() else {
        panic!("expected OAuth credentials");
    };
    assert_eq!(refresh_token.unwrap().expose(), "rt-1");

    core.remove_account(&account.id).await.unwrap();
    let (last, _) = core.http.requests().pop().unwrap();
    assert_eq!(last, "POST https://id.example.com/revoke");
    assert!(
        core.http
            .bodies
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .contains("token=rt-1")
    );
}

#[tokio::test]
async fn reports_servers_without_oauth() {
    let core = core(server("plain.example.com"));

    let error = core
        .add_account_with_oauth(
            JMAP,
            "plain.example.com",
            &OAuthProvider::default(),
            |_: &Url| -> Result<(), String> { panic!("no browser without OAuth") },
        )
        .await
        .unwrap_err();

    assert!(matches!(error, Error::OAuthUnsupported(_)));
}

fn mailboxes(state: &str, ids: &[&str]) -> serde_json::Value {
    let list: Vec<_> = ids
        .iter()
        .map(|id| {
            serde_json::json!({
                "id": id, "name": id, "parentId": null, "role": null, "sortOrder": 0,
                "totalEmails": 0, "unreadEmails": 0, "totalThreads": 0, "unreadThreads": 0
            })
        })
        .collect();
    serde_json::json!(["Mailbox/get", {
        "accountId": "A13824", "state": state, "notFound": [], "list": list
    }])
}

fn query(ids: &[&str]) -> serde_json::Value {
    serde_json::json!(["Email/query", {
        "accountId": "A13824", "queryState": "q1", "canCalculateChanges": false,
        "position": 0, "ids": ids, "total": ids.len()
    }])
}

/// `Email/get` with one summary per `(id, subject)`, all in the mailbox "inbox-id".
fn emails(state: &str, list: &[(&str, &str)]) -> serde_json::Value {
    let list: Vec<_> = list
        .iter()
        .map(|(id, subject)| {
            serde_json::json!({
                "id": id, "blobId": format!("blob-{id}"), "threadId": format!("t-{id}"),
                "mailboxIds": { "inbox-id": true }, "keywords": {},
                "from": [{ "name": "Joe", "email": "joe@example.com" }], "to": null,
                "subject": subject, "receivedAt": "2026-12-01T09:00:00Z",
                "preview": "", "size": 1024, "hasAttachment": false
            })
        })
        .collect();
    serde_json::json!(["Email/get", {
        "accountId": "A13824", "state": state, "notFound": [], "list": list
    }])
}

fn changes(
    kind: &str,
    old: &str,
    new: &str,
    more: bool,
    changed: [&[&str]; 3],
) -> serde_json::Value {
    let [created, updated, destroyed] = changed;
    serde_json::json!([format!("{kind}/changes"), {
        "accountId": "A13824", "oldState": old, "newState": new, "hasMoreChanges": more,
        "created": created, "updated": updated, "destroyed": destroyed
    }])
}

const API: &str = "POST https://sync.example.com/jmap/";

async fn synced_account(server: FakeServer) -> (Core<FakeServer>, AccountId) {
    let core = core(server);
    let account = core
        .add_account(JMAP, "sync.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();
    (core, account.id)
}

fn subject(core: &Core<FakeServer>, account: &AccountId, email: &str) -> Option<String> {
    core.cache()
        .email(account, email)
        .unwrap()
        .map(|e| e.subject)
}

#[tokio::test]
async fn first_sync_fetches_mailboxes_and_the_newest_emails() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id"]),
        query(&["e1", "e2"]),
        emails("s1", &[("e1", "Hello"), ("e2", "Lunch?")]),
    ]);
    let (core, id) = synced_account(server("sync.example.com").route(API, 200, None, &first)).await;

    let report = core.sync_account(&id).await.unwrap();

    assert_eq!(
        report,
        SyncReport {
            mailboxes: 1,
            emails: 2,
            events: 0,
            tasks: 0,
            contacts: 0,
        }
    );
    assert_eq!(subject(&core, &id, "e2").as_deref(), Some("Lunch?"));
    assert_eq!(
        core.cache()
            .emails_in_mailbox(&id, "inbox-id", 0, 10)
            .unwrap()
            .len(),
        2
    );
    let state = core.cache().sync_state(&id, "Email").unwrap().unwrap();
    assert!(state.contains("s1"), "{state}");
    let request = core.http.bodies.lock().unwrap().last().unwrap().clone();
    assert!(request.contains(r#""limit":500"#));
    assert!(request.contains(r#""resultOf":"c1""#));
}

#[tokio::test]
async fn a_sync_under_way_keeps_the_counts_of_what_was_marked_meanwhile() {
    let inbox = |state: &str, unread: u64| {
        let mut inbox = mailboxes(state, &["inbox-id"]);
        inbox[1]["list"][0]["totalEmails"] = 2.into();
        inbox[1]["list"][0]["unreadEmails"] = unread.into();
        inbox
    };
    let first = jmap(&[
        inbox("m1", 2),
        query(&["e1", "e2"]),
        emails("s1", &[("e1", "Hello"), ("e2", "Lunch?")]),
    ]);
    // `since` is the state the sync has to ask from.
    let delta = |since: &str, state: &str, unread| {
        jmap(&[
            changes("Mailbox", since, state, false, [&[], &["inbox-id"], &[]]),
            mailboxes(state, &[]),
            inbox(state, unread),
            changes("Email", "s1", "s1", false, [&[], &[], &[]]),
            emails("s1", &[]),
            emails("s1", &[]),
        ])
    };
    let server = server("sync.example.com")
        .route(API, 200, None, &first)
        .route(API, 200, None, &delta("m1", "m2", 2));
    let (core, id) = synced_account(server).await;
    core.sync_account(&id).await.unwrap();
    let unread = || core.cache().mailboxes(&id).unwrap()[0].unread;
    assert_eq!(unread(), 2);

    let asked = core.http.requests().len();
    let busy = core.http.busy.lock().await;
    let mark = async {
        while core.http.requests().len() == asked {
            tokio::task::yield_now().await;
        }
        let read = |email: &str| {
            let update = addons::EmailUpdate {
                mailboxes: None,
                seen: Some(true),
                flagged: None,
            };
            (email.to_owned(), update)
        };
        let all = [read("e1"), read("e2")];
        outbox::enqueue_changes(&mut core.cache(), &id, &all, "update").unwrap();
        // The server has been told by the time its older answer arrives.
        let queued = core.cache().outbox(&id).unwrap();
        for entry in queued {
            core.cache().dequeue(entry.id).unwrap();
        }
        drop(busy);
    };
    let (synced, ()) = tokio::join!(core.sync_account(&id), mark);
    synced.unwrap();
    assert_eq!(unread(), 0, "the server's count is older than the change");

    core.http.answer(API, &[&delta("m1", "m3", 1)]);
    core.sync_account(&id).await.unwrap();
    let request = core.http.bodies.lock().unwrap().last().unwrap().clone();
    assert!(request.contains(r#""sinceState":"m1""#), "{request}");
    assert_eq!(unread(), 1, "the next sync brings the server's count");
}

#[tokio::test]
async fn later_syncs_apply_only_the_changes() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id", "old-id"]),
        query(&["e1", "e2"]),
        emails("s1", &[("e1", "Hello"), ("e2", "Lunch?")]),
    ]);
    let delta = jmap(&[
        changes("Mailbox", "m1", "m2", false, [&[], &[], &["old-id"]]),
        mailboxes("m2", &[]),
        mailboxes("m2", &[]),
        changes("Email", "s1", "s2", true, [&["e3"], &["e1"], &["e2"]]),
        emails("s2", &[("e3", "New")]),
        emails("s2", &[("e1", "Hello again")]),
    ]);
    let rest = jmap(&[
        changes("Mailbox", "m2", "m2", false, [&[], &[], &[]]),
        mailboxes("m2", &[]),
        mailboxes("m2", &[]),
        changes("Email", "s2", "s3", false, [&["e4"], &[], &[]]),
        emails("s3", &[("e4", "Later")]),
        emails("s3", &[]),
    ]);
    let server = server("sync.example.com")
        .route(API, 200, None, &first)
        .route(API, 200, None, &delta)
        .route(API, 200, None, &rest);
    let (core, id) = synced_account(server).await;
    core.sync_account(&id).await.unwrap();

    let report = core.sync_account(&id).await.unwrap();

    assert_eq!(
        report,
        SyncReport {
            mailboxes: 1,
            emails: 4,
            events: 0,
            tasks: 0,
            contacts: 0,
        }
    );
    assert_eq!(subject(&core, &id, "e1").as_deref(), Some("Hello again"));
    assert_eq!(subject(&core, &id, "e2"), None);
    assert_eq!(subject(&core, &id, "e3").as_deref(), Some("New"));
    assert_eq!(subject(&core, &id, "e4").as_deref(), Some("Later"));
    assert_eq!(core.cache().mailboxes(&id).unwrap().len(), 1);
    let state = core.cache().sync_state(&id, "Email").unwrap().unwrap();
    assert!(state.contains("s3"), "{state}");
    let bodies = core.http.bodies.lock().unwrap();
    assert!(bodies[bodies.len() - 2].contains(r#""sinceState":"s1""#));
    assert!(bodies[bodies.len() - 1].contains(r#""sinceState":"s2""#));
}

#[tokio::test]
async fn starts_over_when_the_server_cannot_calculate_changes() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id"]),
        query(&["e1"]),
        emails("s1", &[("e1", "Hello")]),
    ]);
    let expired = jmap(&[
        changes("Mailbox", "m1", "m1", false, [&[], &[], &[]]),
        mailboxes("m1", &[]),
        mailboxes("m1", &[]),
        serde_json::json!(["error", { "type": "cannotCalculateChanges" }]),
        serde_json::json!(["error", { "type": "invalidResultReference" }]),
        serde_json::json!(["error", { "type": "invalidResultReference" }]),
    ]);
    let fresh = jmap(&[
        changes("Mailbox", "m1", "m1", false, [&[], &[], &[]]),
        mailboxes("m1", &[]),
        mailboxes("m1", &[]),
        query(&["e9"]),
        emails("s9", &[("e9", "Fresh")]),
    ]);
    let server = server("sync.example.com")
        .route(API, 200, None, &first)
        .route(API, 200, None, &expired)
        .route(API, 200, None, &fresh);
    let (core, id) = synced_account(server).await;
    core.sync_account(&id).await.unwrap();

    core.sync_account(&id).await.unwrap();

    assert_eq!(subject(&core, &id, "e1"), None);
    assert_eq!(subject(&core, &id, "e9").as_deref(), Some("Fresh"));
    let state = core.cache().sync_state(&id, "Email").unwrap().unwrap();
    assert!(state.contains("s9"), "{state}");
}

#[tokio::test]
async fn watching_syncs_again_when_the_server_pushes_a_change() {
    let event = r#"data: {"@type":"StateChange","changed":{"A13824":{"Email":"s2"}}}"#;
    let pushed = [": connected", "event: state", event, ""].join("\n");
    watch_a_change(&pushed).await;
}

/// Only a connection that was established starts the retry delay over.
#[tokio::test]
async fn watching_tells_a_lost_connection_from_a_refused_one() {
    for (status, location, established) in [(200, Some("lost"), true), (503, None, false)] {
        let session = session("sync.example.com").replace(
            r#""eventSourceUrl":"""#,
            r#""eventSourceUrl":"https://sync.example.com/events""#,
        );
        let first = jmap(&[
            mailboxes("m1", &[]),
            query(&["e1"]),
            emails("s1", &[("e1", "Hello")]),
        ]);
        let unchanged = jmap(&[
            changes("Mailbox", "m1", "m1", false, [&[], &[], &[]]),
            mailboxes("m1", &[]),
            mailboxes("m1", &[]),
            changes("Email", "s1", "s1", false, [&[], &[], &[]]),
            emails("s1", &[]),
            emails("s1", &[]),
        ]);
        let server = server("sync.example.com")
            .route(
                "GET https://sync.example.com/jmap/session",
                200,
                None,
                &session,
            )
            .route(API, 200, None, &first)
            .route(API, 200, None, &unchanged)
            .route("GET https://sync.example.com/events", status, location, "");
        let (core, id) = synced_account(server).await;
        let mut connected = false;

        let watched = core.watch_once(&id, &mut |_| {}, &mut connected).await;

        assert!(watched.is_err());
        assert_eq!(connected, established);
    }
}

/// The server does not report what changed before it listened.
#[tokio::test]
async fn watching_finds_a_change_from_before_push_was_connected() {
    watch_a_change(": connected").await;
}

/// Watches an account to which a message comes after the first sync.
async fn watch_a_change(stream: &str) {
    let events =
        "https://sync.example.com/events?types={types}&closeafter={closeafter}&ping={ping}";
    let session = session("sync.example.com").replace(
        r#""eventSourceUrl":"""#,
        &format!(r#""eventSourceUrl":"{events}""#),
    );
    let first = jmap(&[
        mailboxes("m1", &[]),
        query(&["e1"]),
        emails("s1", &[("e1", "Hello")]),
    ]);
    let delta = jmap(&[
        changes("Mailbox", "m1", "m1", false, [&[], &[], &[]]),
        mailboxes("m1", &[]),
        mailboxes("m1", &[]),
        changes("Email", "s1", "s2", false, [&["e2"], &[], &[]]),
        emails("s2", &[("e2", "Pushed")]),
        emails("s2", &[]),
    ]);
    let server = server("sync.example.com")
        .route(
            "GET https://sync.example.com/jmap/session",
            200,
            None,
            &session,
        )
        .route(API, 200, None, &first)
        .route(API, 200, None, &delta)
        .route(
            "GET https://sync.example.com/events?types=Email,Mailbox&closeafter=no&ping=60",
            200,
            None,
            stream,
        );
    let (core, id) = synced_account(server).await;
    let mut reports = Vec::new();

    core.watch_once(&id, &mut |part| reports.push(part), &mut false)
        .await
        .unwrap();

    assert_eq!(
        reports,
        // The first sync announces itself; the pushed change is just mail.
        [Synced::Progress, Synced::Mail, Synced::Mail]
    );
    assert_eq!(subject(&core, &id, "e2").as_deref(), Some("Pushed"));
}

#[tokio::test]
async fn the_provider_cannot_reach_another_origin() {
    // After sign-in, the session names an API on another host.
    let elsewhere = session("sync.example.com").replace(
        "https://sync.example.com/jmap/",
        "https://evil.example.com/",
    );
    let server = server("sync.example.com").route(
        "GET https://sync.example.com/jmap/session",
        200,
        None,
        &elsewhere,
    );
    let core = core(server);
    let id = core
        .add_account(JMAP, "sync.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap()
        .id;

    let error = core.sync_account(&id).await.unwrap_err();

    assert!(matches!(&error, Error::NotPermitted(reason) if reason.contains("evil.example.com")));
    assert!(
        core.http
            .requests()
            .iter()
            .all(|(request, _)| !request.contains("evil.example.com"))
    );
}

const RENEW_API: &str = "POST https://renew.example.com/jmap/";

#[tokio::test]
async fn renews_a_rejected_token_and_retries_once() {
    let first = jmap(&[mailboxes("m1", &[]), query(&[]), emails("s1", &[])]);
    let core = core(
        oauth_server("renew.example.com")
            .route(RENEW_API, 401, None, "")
            .route(RENEW_API, 200, None, &first),
    );
    let account = core
        .add_account(JMAP, "renew.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();
    secrets::store(
        &account.id,
        &Credentials::OAuth {
            client_id: "registered-client".to_owned(),
            token_endpoint: "https://id.example.com/token".to_owned(),
            revocation_endpoint: None,
            access_token: Secret::new("revoked"),
            refresh_token: Some(Secret::new("rt-0")),
            expires_at: None,
            scope: None,
            connections: Vec::new(),
            address: String::new(),
        },
    )
    .unwrap();

    core.sync_account(&account.id).await.unwrap();

    let posts: Vec<_> = core
        .http
        .requests()
        .into_iter()
        .filter(|(request, _)| request == RENEW_API)
        .map(|(_, authorization)| authorization.unwrap())
        .collect();
    assert_eq!(posts, ["Bearer revoked", "Bearer at-1"]);
    let state = core.cache().sync_state(&account.id, "Email").unwrap();
    assert!(state.unwrap().contains("s1"));
}

fn addon(permissions: &str) -> dockpost_addon::Manifest {
    dockpost_addon::Manifest::parse(&format!(
        "id = \"org.example.view\"\nversion = \"0.1.0\"\npermissions = {permissions}"
    ))
    .unwrap()
}

#[tokio::test]
async fn add_ons_reach_mail_only_with_the_mail_read_permission() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id"]),
        query(&["e1"]),
        emails("s1", &[("e1", "Hello")]),
    ]);
    let (core, id) = synced_account(server("sync.example.com").route(API, 200, None, &first)).await;
    core.sync_account(&id).await.unwrap();
    let reader = addon(r#"["mail:read"]"#);
    let stranger = addon(r#"["tasks:read"]"#);

    for method in ["mail.accounts", "mail.mailboxes", "mail.emails"] {
        let error = core
            .addon_call(&stranger, method, serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::NotPermitted(reason) if reason.contains("mail:read")),
            "{method}: {error}"
        );
    }

    let accounts = core
        .addon_call(&reader, "mail.accounts", serde_json::json!(null))
        .await
        .unwrap();
    assert_eq!(accounts[0]["id"], id.0.as_str());
    let folders = core
        .addon_call(
            &reader,
            "mail.mailboxes",
            serde_json::json!({ "account": id.0 }),
        )
        .await
        .unwrap();
    assert_eq!(folders[0]["id"], "inbox-id");
    let page = core
        .addon_call(
            &reader,
            "mail.emails",
            serde_json::json!({ "account": id.0, "mailbox": "inbox-id", "limit": 10 }),
        )
        .await
        .unwrap();
    assert_eq!(page[0]["subject"], "Hello");
    assert_eq!(page[0]["receivedAt"], "2026-12-01T09:00:00Z");
    let conversations = core
        .addon_call(
            &reader,
            "mail.emails",
            serde_json::json!({ "account": id.0, "mailbox": "inbox-id", "conversations": true }),
        )
        .await
        .unwrap();
    assert_eq!(conversations, page);
}

#[tokio::test]
async fn refuses_unknown_core_functions_and_malformed_parameters() {
    let core = core(FakeServer::default());
    let reader = addon(r#"["mail:read"]"#);

    let unknown = core
        .addon_call(&reader, "secrets.read", serde_json::json!({}))
        .await
        .unwrap_err();
    let malformed = core
        .addon_call(
            &reader,
            "mail.mailboxes",
            serde_json::json!({ "acount": "x" }),
        )
        .await
        .unwrap_err();

    assert!(matches!(unknown, Error::UnknownMethod(_)));
    assert!(matches!(malformed, Error::InvalidParams(_)));
}

fn body(id: &str, html: &str) -> serde_json::Value {
    serde_json::json!(["Email/get", {
        "accountId": "A13824", "state": "s1", "notFound": [], "list": [{
            "id": id,
            "htmlBody": [{ "partId": "1", "size": 64, "type": "text/html" }],
            "textBody": [],
            "bodyValues": { "1": { "value": html, "isTruncated": false } }
        }]
    }])
}

#[tokio::test]
async fn renders_a_message_safely_and_loads_images_once_the_sender_is_trusted() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id"]),
        query(&["e1"]),
        emails("s1", &[("e1", "Hello")]),
    ]);
    let html = "<script>alert(1)</script><p>Hi</p><img src=\"https://t.example/p.gif\">";
    let message = jmap(&[body("e1", html)]);
    let server = server("sync.example.com")
        .route(API, 200, None, &first)
        .route(API, 200, None, &message)
        .route(API, 200, None, &message)
        .route(API, 200, None, &message)
        .route(API, 200, None, &message);
    let (core, id) = synced_account(server).await;
    core.sync_account(&id).await.unwrap();
    let reader = addon(r#"["mail:read", "mail:write"]"#);
    let params = serde_json::json!({ "account": id.0, "email": "e1" });

    let shown = core
        .addon_call(&reader, "mail.message", params.clone())
        .await
        .unwrap();
    let url = shown["url"].as_str().unwrap();
    let token = url
        .strip_prefix(&format!("{}/", crate::render::message_origin()))
        .unwrap();
    let page = core.rendered(token).unwrap();
    assert_eq!(shown["remoteBlocked"], true);
    assert!(page.html.contains("<p>Hi</p>"));
    assert!(!page.html.contains("<script") && !page.html.contains("t.example"));
    assert!(core.rendered("guessed").is_none());

    // Loading this once shows the images, and trusts nobody.
    let mut once = params.clone();
    once["loadRemote"] = true.into();
    let loaded = core
        .addon_call(&reader, "mail.message", once)
        .await
        .unwrap();
    assert_eq!(loaded["remoteAllowed"], true);
    let again = core
        .addon_call(&reader, "mail.message", params.clone())
        .await
        .unwrap();
    assert_eq!(again["remoteBlocked"], true);

    core.addon_call(&reader, "mail.allowRemoteContent", params.clone())
        .await
        .unwrap();
    let trusted = core
        .addon_call(&reader, "mail.message", params)
        .await
        .unwrap();
    assert_eq!(trusted["remoteBlocked"], false);
    assert_eq!(trusted["remoteAllowed"], true);
}

#[tokio::test]
async fn sync_names_the_accounts_to_sync_now() {
    let (core, id) = synced_account(server("sync.example.com")).await;
    let reader = addon(r#"["mail:read"]"#);
    let all = core
        .addon_call(&reader, "mail.sync", serde_json::json!({}))
        .await
        .unwrap();
    assert_eq!(all, serde_json::json!([id.0]));
    let one = core
        .addon_call(&reader, "mail.sync", serde_json::json!({ "account": id.0 }))
        .await
        .unwrap();
    assert_eq!(one, serde_json::json!([id.0]));
    let unknown = core
        .addon_call(
            &reader,
            "mail.sync",
            serde_json::json!({ "account": "nope" }),
        )
        .await;
    assert!(unknown.is_err());
    let nobody = addon("[]");
    assert!(
        core.addon_call(&nobody, "mail.sync", serde_json::json!({}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn archiving_moves_the_email_on_the_server_and_in_the_cache() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id", "archive-id"]),
        query(&["e1"]),
        emails("s1", &[("e1", "Hello")]),
    ]);
    let updated = jmap(&[serde_json::json!(["Email/set", {
        "accountId": "A13824", "oldState": "s1", "newState": "s2", "updated": { "e1": null }
    }])]);
    let refused = jmap(&[serde_json::json!(["Email/set", {
        "accountId": "A13824", "oldState": "s2", "newState": "s2",
        "notUpdated": { "e1": { "type": "notFound" } }
    }])]);
    let server = server("sync.example.com")
        .route(API, 200, None, &first)
        .route(API, 200, None, &updated)
        .route(API, 200, None, &refused);
    let (core, id) = synced_account(server).await;
    core.sync_account(&id).await.unwrap();
    let writer = addon(r#"["mail:read", "mail:write"]"#);
    let archive = serde_json::json!({
        "account": id.0, "email": "e1", "mailboxes": ["archive-id"], "seen": true
    });

    let read_only = core
        .addon_call(&addon(r#"["mail:read"]"#), "mail.update", archive.clone())
        .await;
    core.addon_call(&writer, "mail.update", archive.clone())
        .await
        .unwrap();
    let refusal = core
        .addon_call(&writer, "mail.update", archive)
        .await
        .unwrap_err();

    assert!(matches!(read_only, Err(Error::NotPermitted(_))));
    let cached = core.cache().email(&id, "e1").unwrap().unwrap();
    assert_eq!(cached.mailboxes, ["archive-id"]);
    assert!(cached.flags.seen);
    assert!(refusal.to_string().contains("notFound"), "{refusal}");
    let counts: Vec<_> = core
        .cache()
        .mailboxes(&id)
        .unwrap()
        .into_iter()
        .map(|m| (m.remote_id, m.total, m.unread))
        .collect();
    assert!(
        counts.contains(&("archive-id".to_owned(), 1, 0)),
        "{counts:?}"
    );
}

#[tokio::test]
async fn many_emails_are_marked_at_once_and_a_refused_one_goes_back() {
    let first = jmap(&[
        mailboxes("m1", &["inbox-id"]),
        query(&["e1", "e2"]),
        emails("s1", &[("e1", "One"), ("e2", "Two")]),
    ]);
    let set = |answer: serde_json::Value| jmap(&[serde_json::json!(["Email/set", answer])]);
    let updated = set(serde_json::json!({
        "accountId": "A13824", "oldState": "s1", "newState": "s2", "updated": { "e1": null }
    }));
    let refused = set(serde_json::json!({
        "accountId": "A13824", "oldState": "s2", "newState": "s2",
        "notUpdated": { "e2": { "type": "forbidden" } }
    }));
    let server = server("sync.example.com")
        .route(API, 200, None, &first)
        .route(API, 200, None, &updated)
        .route(API, 200, None, &refused);
    let (core, id) = synced_account(server).await;
    core.sync_account(&id).await.unwrap();
    let flags = |email: &str| core.cache().email(&id, email).unwrap().unwrap().flags;
    let unread = || core.cache().mailboxes(&id).unwrap()[0].unread;
    let (was, before) = (flags("e2").seen, unread());

    let refusal = core
        .addon_call(
            &addon(r#"["mail:write"]"#),
            "mail.mark",
            serde_json::json!({ "account": id.0, "emails": ["e1", "e2", "e1"], "seen": !was }),
        )
        .await
        .unwrap_err();

    assert!(refusal.to_string().contains("forbidden"), "{refusal}");
    assert_eq!((flags("e1").seen, flags("e2").seen), (!was, was));
    assert_eq!(
        unread().abs_diff(before),
        1,
        "each counts once, the refused one not at all"
    );
    assert!(core.cache().outbox(&id).unwrap().is_empty());
}

#[tokio::test]
async fn add_ons_keep_settings_of_their_own_without_any_permission() {
    let core = core(FakeServer::default());
    let mine = addon("[]");
    let other = dockpost_addon::Manifest::parse(
        "id = \"org.example.other\"\nversion = \"0.1.0\"\npermissions = []",
    )
    .unwrap();
    let get = serde_json::json!({ "key": "folders" });
    let order = serde_json::json!({ "order": ["inbox-id", "archive-id"] });

    core.addon_call(
        &mine,
        "storage.set",
        serde_json::json!({ "key": "folders", "value": order }),
    )
    .await
    .unwrap();

    assert_eq!(
        core.addon_call(&mine, "storage.get", get.clone())
            .await
            .unwrap(),
        order
    );
    assert_eq!(
        core.addon_call(&other, "storage.get", get.clone())
            .await
            .unwrap(),
        serde_json::Value::Null
    );
    let huge = serde_json::json!({ "key": "big", "value": "x".repeat(2 << 20) });
    let refused = core.addon_call(&mine, "storage.set", huge).await;
    assert!(
        matches!(refused, Err(Error::InvalidParams(_))),
        "{refused:?}"
    );
    core.addon_call(
        &mine,
        "storage.set",
        serde_json::json!({ "key": "folders", "value": null }),
    )
    .await
    .unwrap();
    assert_eq!(
        core.addon_call(&mine, "storage.get", get).await.unwrap(),
        serde_json::Value::Null
    );
}

/// What sending needs to know first: the drafts and sent folders, and an identity.
fn compose_context() -> String {
    jmap(&[
        serde_json::json!(["Mailbox/get", { "accountId": "A13824", "state": "m1", "notFound": [], "list": [
            { "id": "drafts-id", "name": "Drafts", "parentId": null, "role": "drafts", "sortOrder": 0,
              "totalEmails": 0, "unreadEmails": 0, "totalThreads": 0, "unreadThreads": 0 },
            { "id": "sent-id", "name": "Sent", "parentId": null, "role": "sent", "sortOrder": 0,
              "totalEmails": 0, "unreadEmails": 0, "totalThreads": 0, "unreadThreads": 0 }
        ] }]),
        serde_json::json!(["Identity/get", { "accountId": "A13824", "state": "i1", "notFound": [],
            "list": [{ "id": "identity-id", "name": "Jane", "email": "jane@example.com" }] }]),
    ])
}

/// The answer to looking up a message by its `Message-ID`.
fn found(emails: serde_json::Value) -> String {
    jmap(&[
        serde_json::json!(["Email/query", { "accountId": "A13824", "queryState": "q", "canCalculateChanges": false,
            "position": 0, "ids": [], "total": 0 }]),
        serde_json::json!(["Email/get", { "accountId": "A13824", "state": "s", "notFound": [], "list": emails }]),
    ])
}

fn created(key: &str, id: &str) -> serde_json::Value {
    serde_json::json!({ key: { "id": id } })
}

fn draft_message() -> serde_json::Value {
    serde_json::json!({ "to": [{ "email": "joe@example.com" }], "subject": "Hi", "text": "Hello Joe" })
}

fn submissions(server: &FakeServer) -> usize {
    let bodies = server.bodies.lock().unwrap();
    bodies
        .iter()
        .filter(|b| b.contains("EmailSubmission/set"))
        .count()
}

#[tokio::test]
async fn a_message_sent_while_the_answer_is_lost_goes_out_exactly_once() {
    let server = server("sync.example.com")
        .route(API, 200, None, &compose_context())
        .route(API, 200, None, &found(serde_json::json!([])))
        .route(API, 0, None, "")
        .route(API, 200, None, &compose_context())
        .route(
            API,
            200,
            None,
            &found(serde_json::json!([{ "id": "m1", "keywords": { "$seen": true } }])),
        );
    let (core, id) = synced_account(server).await;
    let writer = addon(r#"["mail:write", "mail:send"]"#);
    // Marked as saved, so the flush only sends and needs no answers for saving drafts.
    core.cache()
        .put_draft(&dockpost_cache::Draft {
            id: "d1".to_owned(),
            account: id.clone(),
            message: draft_message().to_string(),
            remote_id: None,
            saved: true,
            updated_at_ms: 1,
        })
        .unwrap();

    let first = core
        .addon_call(
            &writer,
            "mail.send",
            serde_json::json!({ "account": id.0, "draft": "d1" }),
        )
        .await
        .unwrap();
    let waiting = core.outbox(&id).unwrap();
    let refusals = core.flush(&id).await.unwrap();

    assert_eq!(first["queued"], true);
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].attempts, 1);
    assert!(refusals.is_empty());
    assert!(core.outbox(&id).unwrap().is_empty());
    assert!(core.cache().drafts(&id).unwrap().is_empty());
    assert_eq!(
        submissions(&core.http),
        1,
        "the retry found the message and did not send it again"
    );
}

#[tokio::test]
async fn a_draft_changed_elsewhere_keeps_both_versions() {
    let first_save = jmap(&[serde_json::json!(["Email/set", {
        "accountId": "A13824", "oldState": "1", "newState": "2", "created": created("new", "m1")
    }])]);
    let conflicting_save = jmap(&[serde_json::json!(["Email/set", {
        "accountId": "A13824", "oldState": "3", "newState": "4", "created": created("new", "m2"),
        "notDestroyed": { "m1": { "type": "notFound" } }
    }])]);
    let server = server("sync.example.com")
        .route(API, 200, None, &compose_context())
        .route(API, 200, None, &first_save)
        .route(API, 200, None, &compose_context())
        .route(API, 200, None, &conflicting_save);
    let (core, id) = synced_account(server).await;
    let writer = addon(r#"["mail:write"]"#);

    let saved = core
        .addon_call(
            &writer,
            "mail.saveDraft",
            serde_json::json!({ "account": id.0, "message": draft_message() }),
        )
        .await
        .unwrap();
    let draft = saved["id"].as_str().unwrap();
    core.addon_call(
        &writer,
        "mail.saveDraft",
        serde_json::json!({ "account": id.0, "draft": draft, "message": { "subject": "Edited", "to": [] } }),
    )
    .await
    .unwrap();

    let kept = core.cache().draft(&id, draft).unwrap().unwrap();
    assert!(kept.saved);
    assert_eq!(kept.remote_id.as_deref(), Some("m2"));
    assert!(kept.message.contains("Edited"));
    let bodies = core.http.bodies.lock().unwrap();
    assert!(bodies.last().unwrap().contains(r#""destroy":["m1"]"#));
}

#[tokio::test]
async fn an_html_draft_is_kept_sanitized_and_the_jmap_provider_saves_both_bodies() {
    let saved = jmap(&[serde_json::json!(["Email/set", {
        "accountId": "A13824", "oldState": "1", "newState": "2", "created": created("new", "m1")
    }])]);
    let server = server("sync.example.com")
        .route(API, 200, None, &compose_context())
        .route(API, 200, None, &saved);
    let (core, id) = synced_account(server).await;
    let writer = addon(r#"["mail:write"]"#);
    let mut message = draft_message();
    message["html"] =
        "<p><b>Hello</b> Joe</p><script>alert(1)</script><img src=\"https://t.example/p.gif\">"
            .into();

    let draft = core
        .addon_call(
            &writer,
            "mail.saveDraft",
            serde_json::json!({ "account": id.0, "message": message }),
        )
        .await
        .unwrap();

    let kept = core
        .cache()
        .draft(&id, draft["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert!(kept.saved);
    assert!(
        kept.message.contains("<p><b>Hello</b> Joe</p>"),
        "{}",
        kept.message
    );
    assert!(!kept.message.contains("script") && !kept.message.contains("t.example"));
    let bodies = core.http.bodies.lock().unwrap();
    let saved = bodies.last().unwrap();
    assert!(
        saved.contains("Hello Joe") && saved.contains("htmlBody"),
        "{saved}"
    );
    assert!(saved.contains("<p><b>Hello</b> Joe</p>"), "{saved}");
}

#[tokio::test]
async fn an_html_body_goes_to_a_provider_that_sends_html() {
    let (mut instance, _provider) = misbehaving("plain").await;
    let message = addons::Outgoing {
        message_id: "draft-1@example.com".to_owned(),
        from: None,
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Hi".to_owned(),
        text: "Hi".to_owned(),
        reply_to_email: None,
        draft: None,
    };
    let html = instance
        .save_draft(&message, Some("<b>Hi</b>"))
        .await
        .unwrap();
    let text = instance.save_draft(&message, None).await.unwrap();
    assert_eq!(html, "html:<b>Hi</b>");
    assert_eq!(text, "text");
}

#[tokio::test]
async fn a_refused_message_waits_in_the_outbox_until_the_user_edits_it() {
    let refused = jmap(&[
        serde_json::json!(["Email/set", { "accountId": "A13824", "oldState": "1", "newState": "2",
            "created": created("new", "m1") }]),
        serde_json::json!(["EmailSubmission/set", { "accountId": "A13824", "oldState": "1", "newState": "1",
            "notCreated": { "send": { "type": "forbiddenToSend", "description": "quota" } } }]),
    ]);
    let server = server("sync.example.com")
        .route(API, 200, None, &compose_context())
        .route(API, 200, None, &found(serde_json::json!([])))
        .route(API, 200, None, &refused)
        .route(API, 200, None, &compose_context())
        .route(API, 200, None, &jmap(&[serde_json::json!(["Email/set", {
            "accountId": "A13824", "oldState": "2", "newState": "3", "created": created("new", "m2")
        }])]));
    let (core, id) = synced_account(server).await;
    let sender = addon(r#"["mail:read", "mail:write", "mail:send"]"#);
    core.cache()
        .put_draft(&dockpost_cache::Draft {
            id: "d1".to_owned(),
            account: id.clone(),
            message: draft_message().to_string(),
            remote_id: None,
            saved: true,
            updated_at_ms: 1,
        })
        .unwrap();

    let error = core
        .addon_call(
            &sender,
            "mail.send",
            serde_json::json!({ "account": id.0, "draft": "d1" }),
        )
        .await
        .unwrap_err();
    let outbox = core
        .addon_call(
            &sender,
            "mail.outbox",
            serde_json::json!({ "account": id.0 }),
        )
        .await
        .unwrap();
    core.addon_call(
        &sender,
        "mail.editSend",
        serde_json::json!({ "account": id.0, "id": outbox[0]["id"] }),
    )
    .await
    .unwrap();

    assert!(error.to_string().contains("forbiddenToSend"), "{error}");
    assert_eq!(outbox[0]["failed"], true);
    assert_eq!(outbox[0]["error"]["code"], error.code());
    assert!(
        outbox[0]["error"]["values"]["detail"]
            .as_str()
            .unwrap()
            .contains("forbiddenToSend")
    );
    assert_eq!(outbox[0]["subject"], "Hi");
    assert!(core.outbox(&id).unwrap().is_empty());
    let drafts = core.cache().drafts(&id).unwrap();
    assert!(drafts[0].message.contains("Hello Joe"));
}

const TEST_PROVIDER: &[u8] = include_bytes!(env!("DOCKPOST_TEST_PROVIDER"));

/// The misbehaving test provider under tight limits, and an account it serves as `remote_id`.
async fn misbehaving(
    remote_id: &str,
) -> (addons::Instance<FakeServer>, addons::Provider<FakeServer>) {
    mock_keychain();
    let component = wasmtime::component::Component::new(addons::engine(), TEST_PROVIDER).unwrap();
    let limits = addons::Limits {
        fuel: 100_000_000,
        memory: 16 << 20,
        time: std::time::Duration::from_secs(10),
    };
    let manifest = "id = \"org.example.test\"\nversion = \"0.1.0\"\nprovides = [\"mail.store\"]";
    let provider = addons::Provider::load(manifest, &component, limits).unwrap();
    let account = Account {
        id: AccountId(format!("test:{remote_id}")),
        provider: "org.example.test".to_owned(),
        remote_id: remote_id.to_owned(),
        name: "test".to_owned(),
        server: "https://limits.example.com/".to_owned(),
        contracts: Vec::new(),
    };
    let basic = Credentials::Basic {
        username: "jane".to_owned(),
        password: Secret::new(PASSWORD),
        servers: Vec::new(),
        address: String::new(),
    };
    secrets::store(&account.id, &basic).unwrap();
    let http = std::sync::Arc::new(FakeServer::default());
    (provider.start(http, &account).await.unwrap(), provider)
}

fn no_states() -> addons::States {
    addons::States {
        mailboxes: None,
        emails: None,
    }
}

#[tokio::test]
async fn stops_a_component_that_computes_forever() {
    let (mut looping, _) = misbehaving("loop").await;

    let error = looping.sync(&no_states()).await.unwrap_err();

    assert!(
        matches!(&error, Error::Addon(reason) if reason.contains("computing budget")),
        "{error}"
    );
    let (mut next, _) = misbehaving("quiet").await;
    assert!(next.sync(&no_states()).await.is_ok());
}

#[tokio::test]
async fn stops_a_component_that_allocates_without_limit() {
    let (mut hungry, _) = misbehaving("allocate").await;

    let error = hungry.sync(&no_states()).await.unwrap_err();

    assert!(
        matches!(&error, Error::Addon(reason) if reason.contains("more than 16 MiB of memory")),
        "{error}"
    );
    let (mut next, _) = misbehaving("quiet").await;
    assert!(next.sync(&no_states()).await.is_ok());
}

#[tokio::test]
async fn hands_no_oversized_response_to_a_provider() {
    let huge = " ".repeat((64 << 20) + 1);
    let core = core(server("large.example.com").route(
        "POST https://large.example.com/jmap/",
        200,
        None,
        &huge,
    ));
    let account = core
        .add_account(JMAP, "large.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();

    let error = core.sync_account(&account.id).await.unwrap_err();

    assert!(
        matches!(&error, Error::NotPermitted(reason) if reason.contains("larger than 64 MiB")),
        "{error}"
    );
}

#[tokio::test]
async fn finds_the_server_behind_an_address_at_its_mail_host() {
    let core = core(
        FakeServer::default()
            .route(
                "GET https://mail.example.org/.well-known/jmap",
                307,
                Some("/jmap/session"),
                "",
            )
            .route("GET https://mail.example.org/jmap/session", 401, None, "")
            .route(
                "GET https://mail.example.org/.well-known/oauth-authorization-server",
                200,
                None,
                METADATA,
            ),
    );

    let found = core.discover(" jane@example.org ").await.unwrap();

    assert_eq!(
        found,
        [Service {
            provider: "dockpost.jmap".to_owned(),
            server: "https://mail.example.org/.well-known/jmap".to_owned(),
            smtp: None,
            caldav: None,
            carddav: None,
            username: None,
            sign_in: vec![
                dockpost_addon::SignIn::Browser,
                dockpost_addon::SignIn::Password
            ],
            ask_identity_provider: true,
        }]
    );
    assert!(core.http.requests().iter().all(|(_, auth)| auth.is_none()));
}

#[tokio::test]
async fn finds_nothing_behind_a_web_site_or_a_redirect_elsewhere() {
    let core = core(
        FakeServer::default()
            .route(
                "GET https://example.org/.well-known/jmap",
                200,
                None,
                "<html>Welcome</html>",
            )
            .route(
                "GET https://mail.example.org/.well-known/jmap",
                302,
                Some("https://login.example.net/"),
                "",
            ),
    );

    assert!(core.discover("jane@example.org").await.unwrap().is_empty());
    assert!(
        core.http
            .requests()
            .iter()
            .all(|(url, _)| !url.contains("example.net"))
    );
    let found = core.discover("sync.example.com").await.unwrap();
    assert!(found.is_empty());
    assert!(matches!(
        core.discover("http://mail.example.org").await,
        Err(Error::InsecureServer(_))
    ));
}

#[tokio::test]
async fn offers_a_password_sign_in_when_the_server_has_no_oauth() {
    let core = core(server("sync.example.com"));

    let found = core.discover("sync.example.com").await.unwrap();

    assert_eq!(found[0].server, "https://sync.example.com/.well-known/jmap");
    assert_eq!(found[0].sign_in, [dockpost_addon::SignIn::Password]);
    assert_eq!(core.account_providers()[0].id, JMAP);
}

#[tokio::test]
async fn signing_in_again_keeps_the_accounts_id() {
    let core = core(server("again.example.com"));
    let earlier = Account {
        id: AccountId("jmap:https://again.example.com:A13824".to_owned()),
        provider: JMAP.to_owned(),
        remote_id: "A13824".to_owned(),
        name: "jane@example.com".to_owned(),
        server: "https://again.example.com/jmap/session".to_owned(),
        contracts: Vec::new(),
    };
    core.cache().upsert_account(&earlier).unwrap();

    let account = core
        .add_account(JMAP, "again.example.com", "jane", Secret::new(PASSWORD))
        .await
        .unwrap();

    assert_eq!(account.id, earlier.id);
    assert_eq!(core.accounts().unwrap().len(), 1);
}

#[tokio::test]
async fn a_provider_signs_in_to_a_service_that_is_not_mail() {
    let mut core = core(FakeServer::default().route(
        "PROPFIND https://tickets.example.com/",
        200,
        None,
        "Jane's desk",
    ));
    let component = wasmtime::component::Component::new(addons::engine(), TEST_PROVIDER).unwrap();
    let manifest = "id = \"org.example.tickets\"\nversion = \"0.1.0\"\n\
                    provides = [\"org.example.tickets\"]\n\
                    [contributes.account]\nsign-in = [\"password\"]";
    core.install(addons::Provider::load(manifest, &component, addons::Limits::PROVIDER).unwrap());
    let view = addon(r#"["mail:read"]"#);

    let account = core
        .add_account(
            "org.example.tickets",
            "tickets.example.com",
            "jane",
            Secret::new(PASSWORD),
        )
        .await
        .unwrap();

    assert_eq!(account.name, "Jane's desk");
    assert_eq!(account.provider, "org.example.tickets");
    assert_eq!(
        core.http.headers.lock().unwrap().as_slice(),
        [vec![("depth".to_owned(), "0".to_owned())]]
    );
    assert!(account.uses("org.example.tickets") && !account.uses("mail.store"));
    assert_eq!(
        core.addon_call(&view, "mail.accounts", serde_json::json!(null))
            .await
            .unwrap(),
        serde_json::json!([])
    );
    assert!(matches!(
        core.sync_account(&account.id).await,
        Err(Error::Addon(reason)) if reason.contains("serves no mail")
    ));
}

#[tokio::test]
async fn an_installed_provider_serves_accounts_and_leaves_nothing_when_uninstalled() {
    let dir = std::env::temp_dir().join(format!("dockpost-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let core = core(FakeServer::default().route(
        "PROPFIND https://tickets.example.com/",
        200,
        None,
        "Jane's desk",
    ))
    .with_addon_data(&dir, [7; 32]);
    let manifest = "id = \"org.example.tickets\"\nversion = \"0.1.0\"\n\
                    provides = [\"tickets.store\"]\n\
                    [contributes.account]\nsign-in = [\"password\"]";
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    let tickets = "org.example.tickets";

    core.install_provider(&package).unwrap();
    let account = core
        .add_account(
            tickets,
            "tickets.example.com",
            "jane",
            Secret::new(PASSWORD),
        )
        .await
        .unwrap();
    std::fs::write(dir.join(format!("{tickets}.db")), b"").unwrap();
    core.cache()
        .set_addon_value(tickets, "k", Some("1"))
        .unwrap();

    assert!(matches!(
        core.uninstall_addon(tickets),
        Err(Error::AddonInUse(_))
    ));
    core.remove_account(&account.id).await.unwrap();
    core.uninstall_addon(tickets).unwrap();
    assert!(core.account_providers().iter().all(|p| p.id != tickets));
    assert!(!dir.join(format!("{tickets}.db")).exists());
    assert_eq!(core.cache().addon_value(tickets, "k").unwrap(), None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_cache_key_is_created_once_and_kept_in_the_keychain() {
    mock_keychain();

    let key = cache_key().unwrap();

    assert_eq!(cache_key().unwrap(), key);
    assert_ne!(key, [0; 32]);
}

#[tokio::test]
async fn a_provider_keeps_its_own_database_and_reaches_no_other() {
    let (mut first, provider) = misbehaving("database").await;
    let account = Account {
        id: AccountId("test:database".to_owned()),
        provider: "org.example.test".to_owned(),
        remote_id: "database".to_owned(),
        name: "test".to_owned(),
        server: "https://limits.example.com/".to_owned(),
        contracts: Vec::new(),
    };

    let once = first.sync(&no_states()).await.unwrap();
    let mut again = provider
        .start(std::sync::Arc::new(FakeServer::default()), &account)
        .await
        .unwrap();
    let twice = again.sync(&no_states()).await.unwrap();
    let (mut other, _) = misbehaving("database").await;
    let elsewhere = other.sync(&no_states()).await.unwrap();

    assert_eq!(once.mailboxes[0].total, 1);
    assert_eq!(
        twice.mailboxes[0].total, 2,
        "the database outlives an instance"
    );
    assert_eq!(
        elsewhere.mailboxes[0].total, 1,
        "another provider has its own"
    );
    assert_eq!(
        once.mailboxes[0].unread, 1,
        "the mail cache stayed out of reach"
    );
}

const GRAPH: &str = "https://graph.microsoft.com/v1.0";

/// A Graph message as `messages/delta` returns it.
fn graph_message(id: &str, folder: &str, subject: &str, read: bool) -> serde_json::Value {
    serde_json::json!({
        "@odata.etag": "W/\"CQAAABYAAAA\"", "id": id, "conversationId": "AAQkConv1",
        "parentFolderId": folder, "isRead": read, "isDraft": false,
        "flag": { "flagStatus": "notFlagged" },
        "from": { "emailAddress": { "name": "Joe", "address": "joe@example.com" } },
        "toRecipients": [{ "emailAddress": { "name": "Jane Doe", "address": "jane@example.com" } }],
        "subject": subject, "receivedDateTime": "2026-12-01T09:30:00Z",
        "bodyPreview": "See you at noon", "hasAttachments": false
    })
}

fn graph_folder(id: &str, name: &str, parent: &str, total: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id, "displayName": name, "parentFolderId": parent, "childFolderCount": 0,
        "unreadItemCount": 1, "totalItemCount": total, "isHidden": false
    })
}

/// An Outlook.com account as Graph serves it: folders on two delta pages, the inbox's
/// messages on two, and nothing new after that.
fn graph_server() -> FakeServer {
    let delta = |folder: &str| format!("GET {GRAPH}/me/mailFolders/{folder}/messages/delta");
    let link = |query: &str| format!("{GRAPH}/me/mailFolders/AQMkInbox/messages/delta?{query}");
    let empty = |folder: &str| {
        serde_json::json!({ "value": [],
            "@odata.deltaLink": format!("{GRAPH}/me/mailFolders/{folder}/messages/delta?$deltatoken=e") })
        .to_string()
    };
    let batch = serde_json::json!({ "responses": [
        { "id": "inbox", "status": 200, "body": { "id": "AQMkInbox" } },
        { "id": "archive", "status": 404, "body": { "error": { "code": "ErrorFolderNotFound", "message": "Not found" } } },
        { "id": "drafts", "status": 200, "body": { "id": "AQMkDrafts" } },
        { "id": "sentitems", "status": 200, "body": { "id": "AQMkSent" } },
        { "id": "junkemail", "status": 404, "body": {} },
        { "id": "deleteditems", "status": 404, "body": {} }
    ] });
    FakeServer::default()
        .route(
            &format!("GET {GRAPH}/me?$select=id,displayName,mail,userPrincipalName"),
            200,
            None,
            r#"{"id":"7c2a1b5e9d3f4a60","displayName":"Jane Doe","mail":null,"userPrincipalName":"jane@example.com"}"#,
        )
        .route(
            &format!("GET {GRAPH}/me/mailFolders/delta"),
            200,
            None,
            &serde_json::json!({
                "value": [graph_folder("AQMkInbox", "Inbox", "AQMkRoot", 2), graph_folder("AQMkDrafts", "Drafts", "AQMkRoot", 0)],
                "@odata.nextLink": format!("{GRAPH}/me/mailFolders/delta?$skiptoken=f2")
            })
            .to_string(),
        )
        .route(
            &format!("GET {GRAPH}/me/mailFolders/delta?$skiptoken=f2"),
            200,
            None,
            &serde_json::json!({
                "value": [graph_folder("AQMkSent", "Sent Items", "AQMkRoot", 0), graph_folder("AQMkReceipts", "Receipts", "AQMkInbox", 0)],
                "@odata.deltaLink": format!("{GRAPH}/me/mailFolders/delta?$deltatoken=f")
            })
            .to_string(),
        )
        .route(&format!("POST {GRAPH}/$batch"), 200, None, &batch.to_string())
        .route(&format!("GET {GRAPH}/me/calendars"), 200, None, r#"{"value":[]}"#)
        .route(&format!("GET {GRAPH}/me/todo/lists"), 200, None, r#"{"value":[]}"#)
        .route(&format!("GET {GRAPH}/me/contactFolders?$top=100"), 200, None, r#"{"value":[]}"#)
        .route(&format!("GET {GRAPH}/me/contacts?$select=id&$top=1"), 200, None, r#"{"value":[]}"#)
        .route(
            &format!("GET {GRAPH}/me/contacts?$select=id,changeKey&$top=500"),
            200,
            None,
            r#"{"value":[{"id":"C1","changeKey":"1"}]}"#,
        )
        .route(
            &format!("GET {GRAPH}/me/contacts?$top=200"),
            200,
            None,
            r#"{"value":[{"id":"C1","displayName":"Sam Sender"}]}"#,
        )
        .route(
            &delta("AQMkInbox"),
            200,
            None,
            &serde_json::json!({ "value": [graph_message("AAMk1", "AQMkInbox", "Lunch?", false)],
                "@odata.nextLink": link("$skiptoken=m2") })
            .to_string(),
        )
        .route(
            &format!("GET {}", link("$skiptoken=m2")),
            200,
            None,
            &serde_json::json!({ "value": [graph_message("AAMk2", "AQMkInbox", "Invoice", false)],
                "@odata.deltaLink": link("$deltatoken=m3") })
            .to_string(),
        )
        .route(
            &format!("GET {}", link("$deltatoken=m3")),
            200,
            None,
            &serde_json::json!({ "value": [], "@odata.deltaLink": link("$deltatoken=m3") })
                .to_string(),
        )
        .route(&delta("AQMkDrafts"), 200, None, &empty("AQMkDrafts"))
        .route(&delta("AQMkSent"), 200, None, &empty("AQMkSent"))
        .route(&delta("AQMkReceipts"), 200, None, &empty("AQMkReceipts"))
}

async fn graph_account(server: FakeServer) -> (Core<FakeServer>, Account) {
    let core = core(server);
    let account = core
        .add_account("dockpost.graph", GRAPH, "jane", Secret::new(PASSWORD))
        .await
        .unwrap();
    (core, account)
}

#[tokio::test]
async fn syncs_an_outlook_account_from_graph_deltas() {
    let server = graph_server().route(&format!("PATCH {GRAPH}/me/messages/AAMk1"), 200, None, "{}");
    let (core, account) = graph_account(server).await;
    let id = &account.id;

    core.sync_account(id).await.unwrap();

    assert_eq!(account.name, "jane@example.com");
    assert_eq!(account.server, GRAPH);
    let mailboxes = core.cache().mailboxes(id).unwrap();
    let mailbox = |name: &str| mailboxes.iter().find(|m| m.name == name).unwrap();
    assert_eq!(mailboxes.len(), 4);
    assert_eq!(mailbox("Inbox").role, Some(dockpost_model::Role::Inbox));
    assert_eq!(mailbox("Sent Items").role, Some(dockpost_model::Role::Sent));
    assert_eq!(
        mailbox("Inbox").parent,
        None,
        "the hidden root is no parent"
    );
    assert_eq!(mailbox("Receipts").parent.as_deref(), Some("AQMkInbox"));
    assert!(mailbox("Inbox").sort_order < mailbox("Sent Items").sort_order);
    assert!(mailbox("Sent Items").sort_order < mailbox("Receipts").sort_order);
    let lunch = core.cache().email(id, "AAMk1").unwrap().unwrap();
    assert_eq!(lunch.thread, "AAQkConv1");
    assert_eq!(lunch.mailboxes, ["AQMkInbox"]);
    assert!(!lunch.flags.seen);
    assert_eq!(lunch.from[0].email, "joe@example.com");
    assert_eq!(subject(&core, id, "AAMk2").as_deref(), Some("Invoice"));
    let first = core
        .http
        .requests()
        .into_iter()
        .find(|(key, _)| key.contains("AQMkInbox/messages/delta?$select="))
        .unwrap()
        .0;
    assert!(first.contains("&$filter=receivedDateTime%20ge%20"));
    let unread = |core: &Core<FakeServer>| {
        let mailboxes = core.cache().mailboxes(id).unwrap();
        mailboxes.iter().find(|m| m.name == "Inbox").unwrap().unread
    };
    assert_eq!(unread(&core), 1);

    let read = addons::EmailUpdate {
        mailboxes: None,
        seen: Some(true),
        flagged: None,
    };
    core.queue_update(id, "AAMk1", read).await.unwrap();

    assert_eq!(unread(&core), 0, "reading counts before the next sync");

    let link =
        |token| format!("{GRAPH}/me/mailFolders/AQMkInbox/messages/delta?$deltatoken={token}");
    let news = serde_json::json!({ "value": [
            graph_message("AAMk1", "AQMkInbox", "Lunch?", true),
            { "id": "AAMk2", "@removed": { "reason": "deleted" } }
        ],
        "@odata.deltaLink": link("m4") });
    let none = serde_json::json!({ "value": [], "@odata.deltaLink": link("m4") });
    core.http
        .answer(&format!("GET {}", link("m3")), &[&news.to_string()]);
    core.http
        .answer(&format!("GET {}", link("m4")), &[&none.to_string()]);
    core.sync_account(id).await.unwrap();

    assert!(core.cache().email(id, "AAMk1").unwrap().unwrap().flags.seen);
    assert_eq!(subject(&core, id, "AAMk2"), None);
    assert!(
        core.cache()
            .sync_state(id, "Email")
            .unwrap()
            .unwrap()
            .contains("deltatoken=m4")
    );
}

#[tokio::test]
async fn a_graph_change_without_the_message_keeps_its_subject_and_date() {
    let link = |token: &str| {
        format!("{GRAPH}/me/mailFolders/AQMkInbox/messages/delta?$deltatoken={token}")
    };
    // As Graph reports a message that was only opened, and one deleted right after.
    let changes = serde_json::json!({
        "value": [
            { "id": "AAMk1", "parentFolderId": "AQMkInbox", "isRead": true },
            { "id": "AAMkGone", "parentFolderId": "AQMkInbox", "isRead": true },
        ],
        "@odata.deltaLink": link("m5"),
    });
    let roles = r#"{"responses":[{"id":"inbox","status":200,"body":{"id":"AQMkInbox"}}]}"#;
    let messages = serde_json::json!({ "responses": [
        { "id": "1", "status": 404, "body": {} },
        { "id": "0", "status": 200, "body": graph_message("AAMk1", "AQMkInbox", "Lunch?", true) },
    ]});
    let (core, account) = graph_account(graph_server()).await;
    let id = &account.id;
    core.sync_account(id).await.unwrap();
    let before = core.cache().email(id, "AAMk1").unwrap().unwrap();
    let batch = format!("POST {GRAPH}/$batch");
    core.http.answer(&batch, &[roles, &messages.to_string()]);
    core.http
        .answer(&format!("GET {}", link("m3")), &[&changes.to_string()]);

    core.sync_account(id).await.unwrap();

    let after = core.cache().email(id, "AAMk1").unwrap().unwrap();
    assert_eq!(after.subject, "Lunch?");
    assert_eq!(after.received_at, before.received_at);
    assert!(after.flags.seen);
    assert_eq!(subject(&core, id, "AAMkGone"), None);
}

#[tokio::test]
async fn an_attachment_graph_breaks_off_is_fetched_again_and_never_saved_cut() {
    let dir = std::env::temp_dir().join(format!("dockpost-cut-{}", std::process::id()));
    let message = format!("{GRAPH}/me/messages/AAMk1/attachments");
    let file = |id: &str| {
        serde_json::json!({ "@odata.type": "#microsoft.graph.fileAttachment", "id": id,
            "name": format!("{id}.bin"), "contentType": "application/pdf", "size": 20_300 })
    };
    let listed = serde_json::json!({ "value": [file("once"), file("always")] }).to_string();
    let whole = "x".repeat(20_000);
    let cut = r#"xxx{"error":{"code":"InternalServerError","message":"Unable to read response"}}"#;
    let server = graph_server()
        .route(&format!("GET {message}"), 200, None, &listed)
        .route(&format!("GET {message}/once/$value"), 200, None, cut)
        .route(&format!("GET {message}/once/$value"), 200, None, &whole)
        .route(&format!("GET {message}/always/$value"), 200, None, cut);
    let (core, account) = graph_account(server).await;
    let core = core.with_downloads(dir.clone());
    let reader = addon(r#"["mail:read"]"#);
    let save = |attachment: &str| {
        let params = serde_json::json!({ "account": account.id.0, "email": "AAMk1", "attachment": attachment });
        core.addon_call(&reader, "mail.saveAttachment", params)
    };

    save("once").await.unwrap();
    let always = save("always").await;

    assert_eq!(
        std::fs::read(dir.join("once.bin")).unwrap(),
        whole.as_bytes()
    );
    assert!(matches!(always, Err(Error::Unreachable(_))), "{always:?}");
    assert!(!dir.join("always.bin").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn tells_whom_a_graph_message_went_to() {
    let person = |name: &str, address: &str| serde_json::json!({ "emailAddress": { "name": name, "address": address } });
    let fields = "?$select=toRecipients,ccRecipients,bccRecipients,replyTo";
    let headers = serde_json::json!({ "id": "AAMk1", "toRecipients": [person("Jane", "jane@example.com")],
        "ccRecipients": [person("Ann", "ann@example.org")], "bccRecipients": [],
        "replyTo": [person("Team", "team@example.org")] });
    let server = graph_server()
        .route(
            &format!("GET {GRAPH}/me/messages/AAMk1{fields}"),
            200,
            None,
            &headers.to_string(),
        )
        .route(
            &format!("GET {GRAPH}/me/messages/AAMk2{fields}"),
            404,
            None,
            "{}",
        );
    let (core, account) = graph_account(server).await;
    let reader = addon(r#"["mail:read"]"#);
    let of = |email: &str| {
        let params = serde_json::json!({ "account": account.id.0, "email": email });
        core.addon_call(&reader, "mail.recipients", params)
    };

    let known = of("AAMk1").await.unwrap();

    assert_eq!(
        known,
        serde_json::json!({ "to": [{ "name": "Jane", "email": "jane@example.com" }],
            "cc": [{ "name": "Ann", "email": "ann@example.org" }], "bcc": [],
            "replyTo": [{ "name": "Team", "email": "team@example.org" }] })
    );
    assert!(of("AAMk2").await.unwrap().is_null());
}

#[tokio::test]
async fn offers_to_leave_the_list_a_graph_message_came_from() {
    let fields = "?$select=internetMessageHeaders";
    let headers = serde_json::json!({ "id": "AAMk1", "internetMessageHeaders": [
        { "name": "Received", "value": "from mx.example.org" },
        { "name": "List-Unsubscribe", "value": "<https://news.example.org/u>, <mailto:leave@example.org>" },
        { "name": "List-Unsubscribe-Post", "value": "List-Unsubscribe=One-Click" }] });
    let server = graph_server()
        .route(
            &format!("GET {GRAPH}/me/messages/AAMk1{fields}"),
            200,
            None,
            &headers.to_string(),
        )
        .route(
            &format!("GET {GRAPH}/me/messages/AAMk2{fields}"),
            200,
            None,
            r#"{ "id": "AAMk2" }"#,
        )
        .route(
            &format!("GET {GRAPH}/me/messages/AAMk3{fields}"),
            404,
            None,
            "{}",
        );
    let (core, account) = graph_account(server).await;
    let reader = addon(r#"["mail:read"]"#);
    let of = |email: &str| {
        let params = serde_json::json!({ "account": account.id.0, "email": email });
        core.addon_call(&reader, "mail.canUnsubscribe", params)
    };

    let list = of("AAMk1").await.unwrap();

    assert_eq!(
        list,
        serde_json::json!({ "how": "one-click", "target": "news.example.org" })
    );
    // Written by the user, and gone.
    assert!(of("AAMk2").await.unwrap().is_null());
    assert!(of("AAMk3").await.unwrap().is_null());
}

/// A message to send from the Graph account.
fn graph_outgoing(draft: Option<&str>, reply_to: Option<&str>) -> addons::Outgoing {
    addons::Outgoing {
        message_id: "c3f1@example.com".to_owned(),
        from: None,
        to: vec![addons::store::Address {
            name: None,
            email: "joe@example.com".to_owned(),
        }],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Re: Lunch?".to_owned(),
        text: "Noon works".to_owned(),
        reply_to_email: reply_to.map(str::to_owned),
        draft: draft.map(str::to_owned),
    }
}

const FIND_SENT: &str = "GET https://graph.microsoft.com/v1.0/me/messages?$select=id,isDraft&$filter=internetMessageId%20eq%20%27%3Cc3f1%40example.com%3E%27";

#[tokio::test]
async fn flags_and_moves_a_message_on_graph() {
    let server = graph_server()
        .route(&format!("PATCH {GRAPH}/me/messages/AAMk1"), 200, None, "{}")
        .route(
            &format!("POST {GRAPH}/me/messages/AAMk1/move"),
            201,
            None,
            r#"{"id":"AAMk1moved"}"#,
        );
    let (core, account) = graph_account(server).await;
    let mut graph = core
        .provider("dockpost.graph")
        .unwrap()
        .start(core.http.clone(), &account)
        .await
        .unwrap();

    graph
        .update(
            "AAMk1",
            &addons::EmailUpdate {
                mailboxes: Some(vec!["AQMkArchive".to_owned()]),
                seen: Some(true),
                flagged: Some(true),
            },
        )
        .await
        .unwrap();

    let keys: Vec<_> = core
        .http
        .requests()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    assert_eq!(
        &keys[keys.len() - 2..],
        [
            format!("PATCH {GRAPH}/me/messages/AAMk1"),
            format!("POST {GRAPH}/me/messages/AAMk1/move")
        ]
    );
    let bodies = core.http.bodies.lock().unwrap();
    assert!(bodies[bodies.len() - 2].contains(r#""flagStatus":"flagged""#));
    assert!(bodies[bodies.len() - 2].contains(r#""isRead":true"#));
    assert!(bodies[bodies.len() - 1].contains(r#""destinationId":"AQMkArchive""#));
}

#[tokio::test]
async fn sends_a_reply_through_graph_exactly_once() {
    let server = graph_server()
        .route(FIND_SENT, 200, None, r#"{"value":[]}"#)
        .route(
            FIND_SENT,
            200,
            None,
            r#"{"value":[{"id":"AAMkSent9","isDraft":false}]}"#,
        )
        .route(
            &format!("POST {GRAPH}/me/messages/AAMk1/createReply"),
            201,
            None,
            r#"{"id":"AAMkReply","isDraft":true}"#,
        )
        .route(
            &format!("PATCH {GRAPH}/me/messages/AAMkReply"),
            200,
            None,
            "{}",
        )
        .route(
            &format!("POST {GRAPH}/me/messages/AAMkReply/send"),
            202,
            None,
            "",
        )
        .route(
            &format!("POST {GRAPH}/me/messages/AAMkOld/permanentDelete"),
            404,
            None,
            r#"{"error":{"code":"ErrorItemNotFound","message":"Not found"}}"#,
        );
    let (core, account) = graph_account(server).await;
    let mut graph = core
        .provider("dockpost.graph")
        .unwrap()
        .start(core.http.clone(), &account)
        .await
        .unwrap();
    let message = graph_outgoing(Some("AAMkOld"), Some("AAMk1"));

    graph.submit(&message, None).await.unwrap();
    graph.submit(&message, None).await.unwrap();

    let sends = core
        .http
        .requests()
        .iter()
        .filter(|(key, _)| key.ends_with("/send"))
        .count();
    assert_eq!(sends, 1, "the retry found the sent message");
    let bodies = core.http.bodies.lock().unwrap();
    let patch = bodies.iter().find(|b| b.contains("Noon works")).unwrap();
    assert!(patch.contains(r#""internetMessageId":"<c3f1@example.com>""#));
    assert!(patch.contains(r#""contentType":"text""#));
}

#[tokio::test]
async fn sends_small_and_large_files_through_graph() {
    let session = "https://outlook.office365.com/api/gv1.0/session?authtoken=t0k3n";
    let attachments = format!("POST {GRAPH}/me/messages/AAMkNew/attachments");
    let server = graph_server()
        .route(
            FIND_SENT,
            200,
            None,
            r#"{"value":[{"id":"AAMkHalf","isDraft":true},{"id":"AAMkOld","isDraft":true}]}"#,
        )
        .route(
            &format!("POST {GRAPH}/me/messages/AAMkHalf/permanentDelete"),
            204,
            None,
            "",
        )
        .route(
            &format!("POST {GRAPH}/me/messages"),
            201,
            None,
            r#"{"id":"AAMkNew","isDraft":true}"#,
        )
        .route(&attachments, 201, None, "{}")
        .route(
            &format!("{attachments}/createUploadSession"),
            201,
            None,
            &format!(r#"{{"uploadUrl":"{session}","nextExpectedRanges":["0-"]}}"#),
        )
        .route(
            &format!("PUT {session}"),
            200,
            None,
            r#"{"nextExpectedRanges":["3145728"]}"#,
        )
        .route(&format!("PUT {session}"), 201, None, "")
        .route(
            &format!("POST {GRAPH}/me/messages/AAMkNew/send"),
            202,
            None,
            "",
        )
        .route(
            &format!("POST {GRAPH}/me/messages/AAMkOld/permanentDelete"),
            204,
            None,
            "",
        );
    let (core, account) = graph_account(server).await;
    let mut graph = core
        .provider("dockpost.graph")
        .unwrap()
        .start(core.http.clone(), &account)
        .await
        .unwrap();
    let contents = [b"abc".to_vec(), vec![b'x'; 4_000_000]];
    let files: Vec<_> = ["a \"quoted\" name}.txt", "large.bin"]
        .iter()
        .zip(&contents)
        .map(|(name, content)| addons::File {
            name: (*name).to_owned(),
            media_type: "text/plain".to_owned(),
            size: content.len() as u64,
        })
        .collect();
    let read = |index: usize, start: u64, end: u64| {
        Ok(contents[index][start as usize..end as usize].to_vec())
    };
    let message = graph_outgoing(Some("AAMkOld"), None);

    graph
        .submit_files(&message, None, &files, read)
        .await
        .unwrap();

    let requests = core.http.requests();
    let puts: Vec<_> = requests
        .iter()
        .filter(|(key, _)| key.starts_with("PUT "))
        .collect();
    assert_eq!(puts.len(), 2);
    assert!(
        puts.iter()
            .all(|(_, authorization)| authorization.is_none()),
        "the session's URL is all it needs"
    );
    let at = |end: &str| requests.iter().position(|(key, _)| key.ends_with(end));
    assert!(at("AAMkHalf/permanentDelete") < at("/me/messages/AAMkNew/send"));
    assert!(at("/createUploadSession") < at("/me/messages/AAMkNew/send"));
    let bodies = core.http.bodies.lock().unwrap();
    let small: serde_json::Value = bodies
        .iter()
        .find(|b| b.contains("contentBytes"))
        .map(|b| serde_json::from_str(b).unwrap())
        .unwrap();
    assert_eq!(small["name"], "a \"quoted\" name}.txt");
    assert_eq!(small["contentBytes"], "YWJj");
    let headers = core.http.headers.lock().unwrap();
    let ranges: Vec<_> = headers
        .iter()
        .flatten()
        .filter(|(name, _)| name == "content-range")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        ranges,
        ["bytes 0-3145727/4000000", "bytes 3145728-3999999/4000000"]
    );
}

#[tokio::test]
async fn saves_a_draft_on_graph_and_drops_the_one_it_replaces() {
    let server = graph_server()
        .route(
            &format!("POST {GRAPH}/me/messages"),
            201,
            None,
            r#"{"id":"AAMkNew"}"#,
        )
        .route(
            &format!("POST {GRAPH}/me/messages/AAMkOld/permanentDelete"),
            204,
            None,
            "",
        );
    let (core, account) = graph_account(server).await;
    let mut graph = core
        .provider("dockpost.graph")
        .unwrap()
        .start(core.http.clone(), &account)
        .await
        .unwrap();

    let id = graph
        .save_draft(&graph_outgoing(Some("AAMkOld"), None), None)
        .await
        .unwrap();

    assert_eq!(id, "AAMkNew");
    assert!(
        core.http
            .requests()
            .iter()
            .any(|(key, _)| key == &format!("POST {GRAPH}/me/messages/AAMkOld/permanentDelete"))
    );
    assert!(graph.body("AAMkGone").await.unwrap().is_none());
}

#[tokio::test]
async fn an_html_draft_reaches_graph_as_an_html_body() {
    let server = graph_server().route(
        &format!("POST {GRAPH}/me/messages"),
        201,
        None,
        r#"{"id":"AAMkNew"}"#,
    );
    let (core, account) = graph_account(server).await;
    let mut graph = core
        .provider("dockpost.graph")
        .unwrap()
        .start(core.http.clone(), &account)
        .await
        .unwrap();

    graph
        .save_draft(&graph_outgoing(None, None), Some("<b>Noon</b> works"))
        .await
        .unwrap();

    let bodies = core.http.bodies.lock().unwrap();
    let created = bodies.last().unwrap();
    assert!(created.contains(r#""contentType":"html""#), "{created}");
    assert!(created.contains("<b>Noon</b> works"), "{created}");
}

#[tokio::test]
async fn an_outlook_address_leads_to_microsoft_sign_in_without_probing() {
    let core = core(FakeServer::default());

    let found = core.discover("Jane@Hotmail.de").await.unwrap();

    assert_eq!(
        found,
        [Service {
            provider: "dockpost.graph".to_owned(),
            server: GRAPH.to_owned(),
            smtp: None,
            caldav: None,
            carddav: None,
            username: None,
            sign_in: vec![dockpost_addon::SignIn::Browser],
            ask_identity_provider: false,
        }]
    );
    assert!(core.http.requests().is_empty());
}

#[tokio::test]
async fn signs_in_to_outlook_with_the_registered_app() {
    let token = "POST https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
    // Its own remote id: the keychain is shared, and graph_account stores a password for the usual one.
    let server = FakeServer::default()
        .route(
            &format!("GET {GRAPH}/me?$select=id,displayName,mail,userPrincipalName"),
            200,
            None,
            r#"{"id":"0e5d8c4b7a2f1e93","displayName":"Jane Doe","mail":null,"userPrincipalName":"jane@example.com"}"#,
        )
        .route(
        token,
        200,
        None,
        r#"{"token_type":"Bearer","scope":"Mail.ReadWrite Mail.Send User.Read","expires_in":3600,"access_token":"EwBo-at","refresh_token":"M.C5-rt"}"#,
    );
    let core = core(server);
    let found = core.discover("jane@outlook.com").await.unwrap();
    let hinted = OAuthProvider {
        login_hint: Some("jane@outlook.com".to_owned()),
        ..OAuthProvider::default()
    };

    // What the add-on's manifest asks for, whichever version this runs with.
    let outlook = addons::Provider::<FakeServer>::graph().unwrap();
    let oauth = outlook.account.unwrap().oauth.unwrap();
    let more = oauth.connections.values().flat_map(|c| &c.scopes);
    let scopes: Vec<_> = oauth.scopes.iter().chain(more).cloned().collect();
    let scopes = scopes.join(" ").leak();
    assert!(scopes.starts_with("User.Read Mail.ReadWrite"));

    let account = core
        .add_account_with_oauth(
            &found[0].provider,
            &found[0].server,
            &hinted,
            browser_for("M.C5-code", "05d9f99d-cf94-4861-82d3-bec4e1ad5762", scopes),
        )
        .await
        .unwrap();

    assert_eq!(account.name, "jane@example.com");
    assert!(account.uses("mail.store"));
    let Credentials::OAuth {
        token_endpoint,
        refresh_token,
        ..
    } = secrets::load(&account.id).unwrap()
    else {
        panic!("expected OAuth credentials");
    };
    assert_eq!(token_endpoint, &token[5..]);
    assert_eq!(refresh_token.unwrap().expose(), "M.C5-rt");
    let me = format!("GET {GRAPH}/me?");
    let requests = core.http.requests();
    let (_, authorization) = requests.iter().find(|(r, _)| r.starts_with(&me)).unwrap();
    assert_eq!(authorization.as_deref(), Some("Bearer EwBo-at"));
}

/// What Mail Classic does on an Outlook.com account, through the add-on API only.
#[tokio::test]
async fn mail_classic_reads_flags_moves_drafts_and_sends_on_outlook() {
    let message = |id: &str| format!("{GRAPH}/me/messages/{id}");
    let server = graph_server()
        .route(&format!("PATCH {}", message("AAMk1")), 200, None, "{}")
        .route(
            &format!("POST {}/move", message("AAMk1")),
            201,
            None,
            r#"{"id":"AAMk1moved"}"#,
        )
        .route(
            &format!("POST {GRAPH}/me/messages"),
            201,
            None,
            r#"{"id":"AAMkDraft1"}"#,
        )
        .route(
            &format!("POST {GRAPH}/me/messages"),
            201,
            None,
            r#"{"id":"AAMkSend1"}"#,
        )
        .route(
            &format!("GET {GRAPH}/me/messages"),
            200,
            None,
            r#"{"value":[]}"#,
        )
        .route(
            &format!("POST {}/send", message("AAMkSend1")),
            202,
            None,
            "",
        )
        .route(
            &format!("POST {}/permanentDelete", message("AAMkDraft1")),
            204,
            None,
            "",
        );
    let (core, account) = graph_account(server).await;
    core.sync_account(&account.id).await.unwrap();
    let view = addon(r#"["mail:read", "mail:write", "mail:send"]"#);
    let call = |method: &'static str, params: serde_json::Value| {
        let (core, view) = (&core, &view);
        async move { core.addon_call(view, method, params).await.unwrap() }
    };
    let email = |id: &str| serde_json::json!({ "account": account.id.0, "email": id });

    let shown = call("mail.message", email("AAMk1")).await;
    let mut flag = email("AAMk1");
    flag["seen"] = true.into();
    flag["flagged"] = true.into();
    call("mail.update", flag).await;
    let mut archive = email("AAMk1");
    archive["mailboxes"] = serde_json::json!(["AQMkReceipts"]);
    call("mail.update", archive).await;
    let saved = call(
        "mail.saveDraft",
        serde_json::json!({ "account": account.id.0, "message": draft_message() }),
    )
    .await;
    let sent = call(
        "mail.send",
        serde_json::json!({ "account": account.id.0, "draft": saved["id"] }),
    )
    .await;

    assert!(shown.is_null(), "the recorded server has no body for it");
    assert_eq!(sent["queued"], false);
    let keys: Vec<_> = core
        .http
        .requests()
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    let position = |wanted: &str| {
        keys.iter()
            .position(|key| key == wanted)
            .unwrap_or_else(|| panic!("never sent {wanted}: {keys:#?}"))
    };
    let patched = position(&format!("PATCH {}", message("AAMk1")));
    let moved = position(&format!("POST {}/move", message("AAMk1")));
    let drafted = position(&format!("POST {GRAPH}/me/messages"));
    let submitted = position(&format!("POST {}/send", message("AAMkSend1")));
    let dropped = position(&format!("POST {}/permanentDelete", message("AAMkDraft1")));
    assert!(patched < moved && moved < drafted && drafted < submitted && submitted < dropped);
    assert!(core.outbox(&account.id).unwrap().is_empty());
    assert!(core.cache().drafts(&account.id).unwrap().is_empty());
    let moved = core.cache().email(&account.id, "AAMk1").unwrap().unwrap();
    assert_eq!(moved.mailboxes, ["AQMkReceipts"]);
    assert!(moved.flags.seen && moved.flags.flagged);
}

#[test]
fn the_calendar_window_spans_365_days_around_the_current_month() {
    let window = sync::calendar_window("2026-12-09T15:30:00Z".parse().unwrap());
    let date = |ms| Timestamp::from_millisecond(ms).unwrap().to_string();

    assert_eq!(date(window.start), "2026-10-02T00:00:00Z");
    assert_eq!(date(window.end), "2027-10-02T00:00:00Z");
}

/// An account whose calendars the test provider serves from its own database.
async fn calendar_account() -> (Core<FakeServer>, Account) {
    calendar_account_at(false).await
}

/// The same, with a provider from before the optional interfaces if it is `old`.
async fn calendar_account_at(old: bool) -> (Core<FakeServer>, Account) {
    let mut core = core(FakeServer::default());
    let component = wasmtime::component::Component::new(addons::engine(), TEST_PROVIDER).unwrap();
    let manifest = "id = \"org.example.test\"\nversion = \"0.1.0\"\n\
                    provides = [\"mail.store\", \"calendar.store\"]";
    let limits = addons::Limits::PROVIDER;
    let mut provider = addons::Provider::load(manifest, &component, limits).unwrap();
    if old {
        provider.forget_sending();
    }
    core.install(provider);
    let account = Account {
        id: AccountId("test:calendar".to_owned()),
        provider: "org.example.test".to_owned(),
        remote_id: "calendar".to_owned(),
        name: "jane@example.com".to_owned(),
        server: "https://calendar.example.com/".to_owned(),
        contracts: vec![Contract {
            name: "calendar.store".to_owned(),
            enabled: true,
        }],
    };
    let basic = Credentials::Basic {
        username: "jane".to_owned(),
        password: Secret::new(PASSWORD),
        servers: Vec::new(),
        address: String::new(),
    };
    secrets::store(&account.id, &basic).unwrap();
    core.cache().upsert_account(&account).unwrap();
    (core, account)
}

#[tokio::test]
async fn creates_changes_and_removes_events_and_lists_their_occurrences() {
    let (core, account) = calendar_account().await;
    let planner = addon(r#"["calendar:read", "calendar:write"]"#);
    let call = |method: &'static str, params: serde_json::Value| {
        let (core, planner) = (&core, &planner);
        async move { core.addon_call(planner, method, params).await }
    };
    let now = Timestamp::now().as_millisecond();
    let at = |days: i64, hours: i64| {
        Timestamp::from_millisecond(now + days * 86_400_000 + hours * 3_600_000)
            .unwrap()
            .to_string()
    };
    let event = |title: &str, day: i64| {
        serde_json::json!({ "calendar": "personal", "title": title,
            "start": at(day, 0), "end": at(day, 1), "timeZone": "Europe/Berlin" })
    };
    let titles = |events: &serde_json::Value| -> Vec<String> {
        events
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["title"].as_str().unwrap().to_owned())
            .collect()
    };
    let month = serde_json::json!({ "from": at(0, 0), "to": at(30, 0) });

    call(
        "calendar.create",
        serde_json::json!({ "account": account.id.0, "event": event("Dentist", 1) }),
    )
    .await
    .unwrap();
    let mut standup = event("Standup", 2);
    standup["recurrence"] = serde_json::json!({ "frequency": "weekly", "count": 3 });
    let series = call(
        "calendar.create",
        serde_json::json!({ "account": account.id.0, "event": standup.clone() }),
    )
    .await
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let all = call("calendar.events", month.clone()).await.unwrap();

    assert_eq!(titles(&all), ["Dentist", "Standup", "Standup", "Standup"]);
    assert_eq!(all[1]["series"], series.as_str());
    assert_eq!(all[1]["allDay"], false);
    assert_eq!(all[1]["timeZone"], "Europe/Berlin");
    let calendars = call("calendar.calendars", serde_json::json!(null))
        .await
        .unwrap();
    assert_eq!(calendars[0]["name"], "Personal");
    assert_eq!(calendars[0]["isDefault"], true);
    assert_eq!(calendars[1]["readOnly"], true);

    let second = format!("{series}/1");
    call(
        "calendar.remove",
        serde_json::json!({ "account": account.id.0, "id": second }),
    )
    .await
    .unwrap();
    standup["title"] = "Daily standup".into();
    call(
        "calendar.update",
        serde_json::json!({ "account": account.id.0,
        "id": format!("{series}/0"), "event": standup.clone(), "scope": "series" }),
    )
    .await
    .unwrap();
    let refused = call(
        "calendar.update",
        serde_json::json!({ "account": account.id.0,
        "id": format!("{series}/2"), "event": standup }),
    )
    .await;

    assert_eq!(
        titles(&call("calendar.events", month.clone()).await.unwrap()),
        ["Dentist", "Daily standup", "Daily standup"]
    );
    assert!(matches!(refused, Err(Error::Provider(_))));

    call(
        "calendar.remove",
        serde_json::json!({ "account": account.id.0,
        "id": format!("{series}/0"), "scope": "series" }),
    )
    .await
    .unwrap();

    assert_eq!(
        titles(&call("calendar.events", month).await.unwrap()),
        ["Dentist"]
    );
}

#[tokio::test]
async fn reminds_once_of_events_that_have_reminders() {
    let (core, account) = calendar_account().await;
    let planner = addon(r#"["calendar:read", "calendar:write"]"#);
    let now = Timestamp::now().as_millisecond();
    let at = |minutes: i64| Timestamp::from_millisecond(now + minutes * 60_000).unwrap();
    let event = |title: &str, start: i64| {
        serde_json::json!({ "calendar": "personal", "title": title,
            "start": at(start).to_string(), "end": at(start + 60).to_string() })
    };
    let with = |mut event: serde_json::Value, reminders: &[u32]| {
        event["reminders"] = reminders.into();
        serde_json::json!({ "account": account.id.0, "event": event })
    };
    let create = async |params| {
        let created = core.addon_call(&planner, "calendar.create", params).await;
        created.unwrap()["id"].as_str().unwrap().to_owned()
    };
    let dentist = create(with(event("Dentist", 60), &[15, 30])).await;
    create(with(event("Quiet", 60), &[])).await;
    create(serde_json::json!({ "account": account.id.0, "event": event("Default", 60) })).await;

    let range = serde_json::json!({ "from": at(0).to_string(), "to": at(2000).to_string() });
    let events = (core.addon_call(&planner, "calendar.events", range).await).unwrap();
    let mut events = events.as_array().unwrap().iter();
    let found = events.find(|e| e["title"] == "Dentist").unwrap();
    assert_eq!(found["reminders"], serde_json::json!([15, 30]));
    let calendars = core.addon_call(&planner, "calendar.calendars", serde_json::json!(null));
    assert_eq!(calendars.await.unwrap()[0]["reminders"], true);

    let mut since = None;
    let mut due = |minutes: i64| -> Vec<String> {
        let due = core.due_reminders(&mut since, at(minutes), &dockpost_model::TimeZone::UTC);
        due.unwrap().into_iter().map(|r| r.event.title).collect()
    };
    assert!(due(0).is_empty());
    assert!(due(29).is_empty());
    assert_eq!(due(31), ["Dentist"]);
    assert!(due(32).is_empty());
    assert_eq!(due(46), ["Dentist"]);

    // Left out when an event changes, its reminders stay.
    let renamed = serde_json::json!({ "account": account.id.0, "id": dentist,
        "event": event("Doctor", 60) });
    core.addon_call(&planner, "calendar.update", renamed)
        .await
        .unwrap();
    create(with(event("Dinner", 120), &[30])).await;
    let utc = dockpost_model::TimeZone::UTC;
    let titles = |mut since, minutes: i64| -> Vec<String> {
        let due = core.due_reminders(&mut since, at(minutes), &utc).unwrap();
        due.into_iter().map(|r| r.event.title).collect()
    };
    assert_eq!(titles(Some(at(20)), 31), ["Doctor"]);
    // A restart goes on where the last reminder came, and what is over needs none.
    assert_eq!(titles(None, 91), ["Doctor", "Dinner"]);
    assert!(titles(Some(at(20)), 500).is_empty());
}

#[tokio::test]
async fn an_older_provider_keeps_events_without_reminders() {
    let (core, account) = calendar_account_at(true).await;
    let planner = addon(r#"["calendar:read", "calendar:write"]"#);
    let start = Timestamp::now().as_millisecond() + 86_400_000;
    let at = |ms: i64| Timestamp::from_millisecond(start + ms).unwrap().to_string();
    let create = async |reminders: Option<Vec<u32>>| {
        let event = serde_json::json!({ "calendar": "personal", "title": "Dentist",
            "start": at(0), "end": at(3_600_000), "reminders": reminders });
        let params = serde_json::json!({ "account": account.id.0, "event": event });
        core.addon_call(&planner, "calendar.create", params).await
    };

    assert!(matches!(
        create(Some(vec![15])).await,
        Err(Error::InvalidParams(_))
    ));
    assert!(create(None).await.is_ok());
    let calendars = core.addon_call(&planner, "calendar.calendars", serde_json::json!(null));
    assert_eq!(calendars.await.unwrap()[0]["reminders"], false);
}

#[tokio::test]
async fn calendars_need_their_permissions_and_a_sane_range() {
    let (core, account) = calendar_account().await;
    core.sync_account(&account.id).await.unwrap();
    let reader = addon(r#"["calendar:read"]"#);
    let year = serde_json::json!({ "from": "2026-01-01T00:00:00Z", "to": "2027-01-01T00:00:00Z" });

    let mail_only = core
        .addon_call(
            &addon(r#"["mail:read"]"#),
            "calendar.calendars",
            serde_json::json!(null),
        )
        .await;
    let read_only = core
        .addon_call(
            &reader,
            "calendar.remove",
            serde_json::json!({ "account": account.id.0, "id": "e1" }),
        )
        .await;
    let too_long = core.addon_call(&reader, "calendar.events", year).await;

    assert!(matches!(mail_only, Err(Error::NotPermitted(_))));
    assert!(matches!(read_only, Err(Error::NotPermitted(_))));
    assert!(matches!(too_long, Err(Error::InvalidParams(_))));
    assert_eq!(core.cache().calendars(&account.id).unwrap().len(), 2);
}

#[tokio::test]
async fn a_jmap_server_with_calendars_syncs_mail_and_expanded_series() {
    let host = "groupware.example.com";
    let session = session(host).replace(
        r#""accountCapabilities":{"urn:ietf:params:jmap:mail":{}}"#,
        r#""accountCapabilities":{"urn:ietf:params:jmap:mail":{},"urn:ietf:params:jmap:calendars":{}}"#,
    );
    assert!(session.contains("calendars"), "{session}");
    let mail = jmap(&[
        mailboxes("m1", &["inbox-id"]),
        query(&[]),
        emails("s1", &[]),
    ]);
    let calendars = serde_json::json!(["Calendar/get", {
        "accountId": "A13824", "state": "k1", "notFound": [],
        "list": [{ "id": "b", "name": "Calendar", "color": null, "isDefault": true,
                   "myRights": { "mayWriteOwn": true } }]
    }]);
    let probe = jmap(&[
        calendars,
        serde_json::json!(["CalendarEvent/get", {
            "accountId": "A13824", "state": "e1", "notFound": [], "list": []
        }]),
    ]);
    let events = jmap(&[serde_json::json!(["CalendarEvent/get", {
        "accountId": "A13824", "state": "e1", "notFound": [],
        "list": [{ "id": "c", "calendarIds": { "b": true }, "title": "Standup",
                   "start": "2026-01-05T10:00:00", "timeZone": "Europe/Berlin",
                   "duration": "PT15M", "recurrenceRules": [{ "frequency": "weekly" }] }]
    }])]);
    let server = FakeServer::default()
        .route(
            &format!("GET https://{host}/.well-known/jmap"),
            200,
            None,
            &session,
        )
        .route(&format!("POST https://{host}/jmap/"), 200, None, &mail)
        .route(&format!("POST https://{host}/jmap/"), 200, None, &probe)
        .route(&format!("POST https://{host}/jmap/"), 200, None, &events);
    let core = core(server);
    let account = core
        .add_account(JMAP, host, "jane", Secret::new(PASSWORD))
        .await
        .unwrap();

    let report = core.sync_account(&account.id).await.unwrap();

    assert!(account.uses("calendar.store"));
    assert_eq!(report.mailboxes, 1);
    // A weekly series across the year-long window.
    assert!((50..=54).contains(&report.events), "{}", report.events);
}

/// An Outlook event as `calendarView` returns it, times in UTC.
fn graph_event(
    id: &str,
    subject: &str,
    start: &str,
    end: &str,
    series: Option<&str>,
) -> serde_json::Value {
    let all_day = !start.contains('T');
    let at = |t: &str| {
        let t = if all_day {
            format!("{t}T00:00:00.0000000")
        } else {
            format!("{t}.0000000")
        };
        serde_json::json!({ "dateTime": t, "timeZone": "UTC" })
    };
    serde_json::json!({ "id": id, "subject": subject, "bodyPreview": "", "location": { "displayName": "" },
        "start": at(start), "end": at(end), "isAllDay": all_day,
        "showAs": if all_day { "free" } else { "busy" },
        "isReminderOn": !all_day, "reminderMinutesBeforeStart": 15,
        "seriesMasterId": series, "type": if series.is_some() { "occurrence" } else { "singleInstance" } })
}

#[tokio::test]
async fn keeps_an_outlook_calendar_through_graph() {
    let view = |calendar: &str| format!("GET {GRAPH}/me/calendars/{calendar}/calendarView");
    let event = |id: &str| format!("{GRAPH}/me/events/{id}");
    let standup = graph_event(
        "AAMkOcc1",
        "Standup",
        "2026-12-14T09:00:00",
        "2026-12-14T09:15:00",
        Some("AAMkMaster"),
    );
    let master = graph_event(
        "AAMkMaster",
        "Standup",
        "2026-12-07T09:00:00",
        "2026-12-07T09:15:00",
        None,
    );
    let server = FakeServer::default()
        .route(
            &format!("GET {GRAPH}/me?$select=id,displayName,mail,userPrincipalName"),
            200,
            None,
            r#"{"id":"7c2a1b5e9d3f4a60","displayName":"Jane Doe","mail":null,"userPrincipalName":"jane@example.com"}"#,
        )
        .route(
            &format!("GET {GRAPH}/me/calendars"),
            200,
            None,
            &serde_json::json!({ "value": [
                { "id": "AAMkCal", "name": "Calendar", "hexColor": "#3555e0", "isDefaultCalendar": true, "canEdit": true },
                { "id": "AAMkBirthdays", "name": "Birthdays", "hexColor": "", "isDefaultCalendar": false, "canEdit": false }
            ] })
            .to_string(),
        )
        .route(
            &view("AAMkCal"),
            200,
            None,
            &serde_json::json!({ "value": [standup.clone()],
                "@odata.nextLink": format!("{GRAPH}/me/calendars/AAMkCal/calendarView?$skiptoken=v2") })
            .to_string(),
        )
        .route(
            &format!("GET {GRAPH}/me/calendars/AAMkCal/calendarView?$skiptoken=v2"),
            200,
            None,
            &serde_json::json!({ "value": [graph_event("AAMkHoliday", "Holiday", "2026-12-24", "2026-12-27", None)] })
                .to_string(),
        )
        .route(&view("AAMkBirthdays"), 200, None, r#"{"value":[]}"#)
        .route(&format!("POST {GRAPH}/me/calendars/AAMkCal/events"), 201, None, r#"{"id":"AAMkNew"}"#)
        .route(&format!("GET {}", event("AAMkOcc1")), 200, None, &standup.to_string())
        .route(&format!("GET {}", event("AAMkMaster")), 200, None, &master.to_string())
        .route(&format!("PATCH {}", event("AAMkMaster")), 200, None, "{}")
        .route(&format!("PATCH {}", event("AAMkOcc1")), 200, None, "{}")
        .route(&format!("DELETE {}", event("AAMkMaster")), 204, None, "");
    let (core, account) = graph_account(server).await;
    let id = &account.id;

    assert!(account.uses("calendar.store"));
    assert_eq!(core.sync_calendars(&account).await.unwrap(), 2);

    let calendars = core.cache().calendars(id).unwrap();
    assert_eq!(calendars.len(), 2);
    assert!(
        calendars
            .iter()
            .any(|c| c.name == "Birthdays" && c.read_only && c.color.is_none())
    );
    let occurrence = core.cache().event(id, "AAMkOcc1").unwrap().unwrap();
    assert_eq!(occurrence.series.as_deref(), Some("AAMkMaster"));
    assert!(
        matches!(occurrence.time, dockpost_model::EventTime::Timed { start, .. } if start.to_string() == "2026-12-14T09:00:00Z")
    );
    let holiday = core.cache().event(id, "AAMkHoliday").unwrap().unwrap();
    assert!(!holiday.busy);
    assert!(
        matches!(holiday.time, dockpost_model::EventTime::AllDay { start, end } if start.to_string() == "2026-12-24" && end.to_string() == "2026-12-27")
    );

    let planner = addon(r#"["calendar:read", "calendar:write"]"#);
    let call = |method: &'static str, params: serde_json::Value| {
        let (core, planner) = (&core, &planner);
        async move { core.addon_call(planner, method, params).await.unwrap() }
    };
    let details = serde_json::json!({ "calendar": "AAMkCal", "title": "Standup",
        "start": "2026-12-14T09:30:00Z", "end": "2026-12-14T09:45:00Z", "timeZone": "Europe/Berlin" });
    let mut weekly = details.clone();
    weekly["recurrence"] = serde_json::json!({ "frequency": "weekly", "count": 4 });
    call(
        "calendar.create",
        serde_json::json!({ "account": id.0, "event": weekly }),
    )
    .await;
    // Outlook keeps one reminder.
    let calendars = call("calendar.calendars", serde_json::json!(null)).await;
    assert_eq!(calendars[0]["reminders"], true);
    let mut details = details;
    assert_eq!(core.cache().reminders(id, "AAMkOcc1").unwrap(), [15]);
    assert!(
        core.cache()
            .reminders(id, "AAMkHoliday")
            .unwrap()
            .is_empty()
    );
    details["reminders"] = serde_json::json!([30, 60]);
    // Moving one occurrence half an hour on moves the whole series by as much.
    call(
        "calendar.update",
        serde_json::json!({ "account": id.0, "id": "AAMkOcc1", "event": details, "scope": "series" }),
    )
    .await;
    call(
        "calendar.update",
        serde_json::json!({ "account": id.0, "id": "AAMkOcc1", "event": details, "scope": "occurrence" }),
    )
    .await;
    call(
        "calendar.remove",
        serde_json::json!({ "account": id.0, "id": "AAMkOcc1", "scope": "series" }),
    )
    .await;

    let bodies: Vec<serde_json::Value> = core
        .http
        .bodies
        .lock()
        .unwrap()
        .iter()
        .map(|b| serde_json::from_str(b).unwrap())
        .collect();
    let created = &bodies[0];
    assert!(created["isReminderOn"].is_null());
    assert_eq!(bodies[1]["isReminderOn"], true);
    assert_eq!(bodies[1]["reminderMinutesBeforeStart"], 30);
    assert_eq!(
        created["start"],
        serde_json::json!({ "dateTime": "2026-12-14T10:30:00", "timeZone": "Europe/Berlin" })
    );
    assert_eq!(
        created["recurrence"]["pattern"],
        serde_json::json!({ "type": "weekly", "interval": 1, "daysOfWeek": ["monday"] })
    );
    assert_eq!(created["recurrence"]["range"]["numberOfOccurrences"], 4);
    assert_eq!(
        bodies[1]["start"]["dateTime"], "2026-12-07T10:30:00",
        "the master moved by 30 minutes"
    );
    assert!(
        bodies[1].get("body").is_none(),
        "an unchanged description keeps the full body"
    );
    let writes: Vec<String> = core
        .http
        .requests()
        .into_iter()
        .map(|(key, _)| key)
        .filter(|key| !key.starts_with("GET"))
        .collect();
    assert_eq!(
        writes,
        [
            format!("POST {GRAPH}/me/calendars/AAMkCal/events"),
            format!("PATCH {}", event("AAMkMaster")),
            format!("PATCH {}", event("AAMkOcc1")),
            format!("DELETE {}", event("AAMkMaster")),
        ]
    );
}

#[tokio::test]
async fn keeps_microsoft_to_do_tasks_through_graph() {
    let lists = format!("{GRAPH}/me/todo/lists");
    let delta = format!("{lists}/AAMkTasks/tasks/delta");
    let task = |id: &str, title: &str, due: Option<&str>, status: &str| {
        serde_json::json!({ "id": id, "title": title, "status": status, "importance": "normal",
            "body": { "content": "", "contentType": "text" },
            "dueDateTime": due.map(|d| serde_json::json!({ "dateTime": d, "timeZone": "UTC" })) })
    };
    let server = FakeServer::default()
        .route(
            &format!("GET {GRAPH}/me?$select=id,displayName,mail,userPrincipalName"),
            200,
            None,
            r#"{"id":"7c2a1b5e9d3f4a60","displayName":"Jane Doe","mail":null,"userPrincipalName":"jane@example.com"}"#,
        )
        .route(
            &format!("GET {lists}"),
            200,
            None,
            &serde_json::json!({ "value": [
                { "id": "AAMkTasks", "displayName": "Tasks", "wellknownListName": "defaultList" },
                { "id": "AAMkFlagged", "displayName": "Flagged email", "wellknownListName": "flaggedEmails" }
            ] })
            .to_string(),
        )
        .route(
            &format!("GET {delta}"),
            200,
            None,
            &serde_json::json!({ "value": [
                    task("AAMkT1", "Pay rent", Some("2026-12-14T23:00:00.0000000"), "notStarted"),
                    task("AAMkT2", "Old", None, "completed")
                ],
                "@odata.deltaLink": format!("{delta}?$deltatoken=t1") })
            .to_string(),
        )
        .route(
            &format!("GET {delta}?$deltatoken=t1"),
            200,
            None,
            &serde_json::json!({ "value": [
                    task("AAMkT1", "Pay rent", Some("2026-12-14T23:00:00.0000000"), "completed"),
                    { "id": "AAMkT2", "@removed": { "reason": "deleted" } }
                ],
                "@odata.deltaLink": format!("{delta}?$deltatoken=t2") })
            .to_string(),
        )
        .route(
            &format!("GET {delta}?$deltatoken=t2"),
            200,
            None,
            &serde_json::json!({ "value": [], "@odata.deltaLink": format!("{delta}?$deltatoken=t2") })
                .to_string(),
        )
        .route(&format!("POST {lists}/AAMkTasks/tasks"), 201, None, r#"{"id":"AAMkNew"}"#)
        .route(&format!("PATCH {lists}/AAMkTasks/tasks/AAMkT1"), 200, None, "{}")
        .route(&format!("DELETE {lists}/AAMkTasks/tasks/AAMkT1"), 204, None, "");
    let (core, account) = graph_account(server).await;
    let id = &account.id;
    assert!(account.uses("tasks.store"));

    assert_eq!(core.sync_tasks(&account).await.unwrap(), 2);

    let lists_cached = core.cache().task_lists(id).unwrap();
    assert_eq!(lists_cached.len(), 1, "flagged emails are no list of tasks");
    assert!(lists_cached[0].is_default);
    let rent = core.cache().task(id, "AAMkT1").unwrap().unwrap();
    assert_eq!(
        rent.due,
        Some("2026-12-15".parse().unwrap()),
        "midnight in Berlin"
    );
    assert!(!rent.done);

    let view = addon(r#"["tasks:read", "tasks:write"]"#);
    let call = |method: &'static str, params: serde_json::Value| {
        let (core, view) = (&core, &view);
        async move { core.addon_call(view, method, params).await }
    };
    let open = call("tasks.tasks", serde_json::json!({})).await.unwrap();
    assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
    assert_eq!(open[0]["due"], "2026-12-15");

    call(
        "tasks.create",
        serde_json::json!({ "account": id.0, "task": { "list": "AAMkTasks", "title": "Call Joe",
            "due": "2026-12-16", "timeZone": "Europe/Berlin" } }),
    )
    .await
    .unwrap();
    call(
        "tasks.update",
        serde_json::json!({ "account": id.0, "id": "AAMkT1", "task": { "title": "Pay rent", "done": true } }),
    )
    .await
    .unwrap();

    // Each write resyncs from the last delta link: the old task is gone, the rent is done.
    assert_eq!(core.cache().task(id, "AAMkT2").unwrap(), None);
    assert!(core.cache().task(id, "AAMkT1").unwrap().unwrap().done);
    call(
        "tasks.remove",
        serde_json::json!({ "account": id.0, "id": "AAMkT1" }),
    )
    .await
    .unwrap();
    let reader = addon(r#"["tasks:read"]"#);
    let refused = core
        .addon_call(
            &reader,
            "tasks.remove",
            serde_json::json!({ "account": id.0, "id": "AAMkT1" }),
        )
        .await;
    assert!(matches!(refused, Err(Error::NotPermitted(_))));

    let bodies: Vec<serde_json::Value> = core
        .http
        .bodies
        .lock()
        .unwrap()
        .iter()
        .map(|b| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(
        bodies[0]["dueDateTime"],
        serde_json::json!({ "dateTime": "2026-12-16T00:00:00", "timeZone": "Europe/Berlin" })
    );
    assert_eq!(bodies[1]["status"], "completed");
    assert!(
        core.http
            .requests()
            .iter()
            .any(|(key, _)| key == &format!("DELETE {lists}/AAMkTasks/tasks/AAMkT1"))
    );
}

#[tokio::test]
async fn an_attachment_is_saved_under_a_name_no_other_file_has() {
    let dir = std::env::temp_dir().join(format!("dockpost-downloads-{}", std::process::id()));
    let server = FakeServer::default()
        .route("PROPFIND https://files.example.com/", 200, None, "Jane")
        .route("GET https://files.example.com/files/m1", 200, None, "%PDF");
    let core = core(server)
        .with_downloads(dir.clone())
        .with_opened(dir.join("opened"));
    let manifest = "id = \"org.example.files\"\nversion = \"0.1.0\"\n\
                    provides = [\"mail.store\"]\n\
                    [contributes.account]\nsign-in = [\"password\"]";
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    core.install_provider(&package).unwrap();
    let account = core
        .add_account(
            "org.example.files",
            "files.example.com",
            "jane",
            Secret::new(PASSWORD),
        )
        .await
        .unwrap();
    let reader = addon(r#"["mail:read"]"#);
    let save = |email: &str| serde_json::json!({ "account": account.id.0, "email": email, "attachment": "1" });

    let listed = core
        .addon_call(
            &reader,
            "mail.attachments",
            serde_json::json!({ "account": account.id.0, "email": "m1" }),
        )
        .await
        .unwrap();
    let first = core
        .addon_call(&reader, "mail.saveAttachment", save("m1"))
        .await
        .unwrap();
    let second = core
        .addon_call(&reader, "mail.saveAttachment", save("m1"))
        .await
        .unwrap();
    let elsewhere = core
        .addon_call(&reader, "mail.saveAttachment", save("elsewhere"))
        .await;
    let without = core
        .addon_call(&addon("[]"), "mail.saveAttachment", save("m1"))
        .await;
    let opened = core
        .addon_call(&reader, "mail.openAttachment", save("m1"))
        .await
        .unwrap();

    assert_eq!(
        listed,
        serde_json::json!([{ "id": "1", "name": "report.pdf", "type": "application/pdf", "size": 4, "embedded": false, "opens": true }]),
        "the view never sees where the file is"
    );
    assert_eq!(first["path"], dir.join("report.pdf").to_str().unwrap());
    assert_eq!(second["path"], dir.join("report (2).pdf").to_str().unwrap());
    assert_eq!(std::fs::read(dir.join("report (2).pdf")).unwrap(), b"%PDF");
    assert!(matches!(elsewhere, Err(Error::NotPermitted(_))));
    assert!(matches!(without, Err(Error::NotPermitted(_))));
    let copy = dir.join("opened").join("report.pdf");
    assert_eq!(opened["path"], copy.to_str().unwrap());
    assert!(std::fs::metadata(&copy).unwrap().permissions().readonly());
    std::fs::remove_dir_all(dir).unwrap();
}

/// An account of the test provider with a draft that has a recipient, and a folder for files.
async fn account_with_draft(
    name: &str,
    server: FakeServer,
) -> (Core<FakeServer>, AccountId, String, std::path::PathBuf) {
    let host = format!("{name}.example.com");
    let dir = std::env::temp_dir().join(format!("dockpost-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let core = core(server.route(&format!("PROPFIND https://{host}/"), 200, None, "Jane"));
    let manifest = "id = \"org.example.files\"\nversion = \"0.1.0\"\n\
                    provides = [\"mail.store\"]\n\
                    [contributes.account]\nsign-in = [\"password\"]";
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    core.install_provider(&package).unwrap();
    let account = core
        .add_account("org.example.files", &host, "jane", Secret::new(PASSWORD))
        .await
        .unwrap();
    let draft = core
        .addon_call(
            &addon(r#"["mail:write"]"#),
            "mail.saveDraft",
            serde_json::json!({ "account": account.id.0, "message": draft_message() }),
        )
        .await
        .unwrap();
    let draft = draft["id"].as_str().unwrap().to_owned();
    (core, account.id, draft, dir)
}

#[tokio::test]
async fn views_learn_the_recipients_and_the_content_of_an_email() {
    let (core, id, _, dir) = account_with_draft("content", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let reader = addon(r#"["mail:read"]"#);
    let of = |email: &str| serde_json::json!({ "account": id.0, "email": email });

    let recipients = core
        .addon_call(&reader, "mail.recipients", of("m1"))
        .await
        .unwrap();
    let content = core
        .addon_call(&reader, "mail.content", of("m1"))
        .await
        .unwrap();
    let gone = core
        .addon_call(&reader, "mail.recipients", of("gone"))
        .await
        .unwrap();
    let no_content = core
        .addon_call(&reader, "mail.content", of("gone"))
        .await
        .unwrap();

    let only = |email: &str| serde_json::json!([{ "name": null, "email": email }]);
    assert_eq!(
        recipients,
        serde_json::json!({
            "to": only("to@example.com"), "cc": only("cc@example.com"), "bcc": [],
            "replyTo": only("answers@example.com"),
        })
    );
    // Clean enough to put into an editor: no scripts, nothing remote, no page title.
    assert_eq!(
        content,
        serde_json::json!({ "html": "<p>Hello <b>you</b></p>", "text": "Hello you" })
    );
    assert!(gone.is_null() && no_content.is_null());
    for method in ["mail.recipients", "mail.content"] {
        let stranger = core.addon_call(&addon("[]"), method, of("m1")).await;
        assert!(matches!(stranger, Err(Error::NotPermitted(_))), "{method}");
    }
}

#[tokio::test]
async fn a_message_held_back_waits_for_its_time_and_can_be_taken_back() {
    let (core, id, draft, dir) = account_with_draft("later", FakeServer::default()).await;
    let writer = addon(r#"["mail:read", "mail:write", "mail:send"]"#);
    let call = |method: &'static str, mut params: serde_json::Value| {
        params["account"] = serde_json::json!(id.0);
        core.addon_call(&writer, method, params)
    };
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    core.attach_files(&id, &draft, &[dir.join("a.txt")])
        .await
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let in_ms = |ms: i64| {
        let at = Timestamp::now().as_millisecond() + ms;
        Timestamp::from_millisecond(at).unwrap().to_string()
    };

    let tomorrow = in_ms(86_400_000);
    let send = serde_json::json!({ "draft": draft, "sendAt": tomorrow });
    let sent = call("mail.send", send).await.unwrap();
    core.flush(&id).await.unwrap();
    let waiting = call("mail.outbox", serde_json::json!({})).await.unwrap();
    let undoable_tomorrow = core.has_undoable();
    let edit = serde_json::json!({ "id": sent["id"] });
    let back = call("mail.editSend", edit.clone()).await.unwrap();
    let again = call("mail.editSend", edit).await;
    let drafts = call("mail.drafts", serde_json::json!({})).await.unwrap();

    assert_eq!(sent["queued"], true);
    assert_eq!(waiting[0]["id"], sent["id"]);
    assert_eq!(waiting[0]["sendAt"], tomorrow);
    assert!(!undoable_tomorrow);
    assert_eq!(drafts[0]["id"], back["id"]);
    assert_eq!(drafts[0]["message"]["text"], "Hello Joe");
    assert_eq!(drafts[0]["files"][0]["name"], "a.txt");
    assert!(matches!(again, Err(Error::InvalidParams(_))), "{again:?}");

    // A moment later: due then, and not before.
    let mut since = i64::MIN;
    let send = serde_json::json!({ "draft": back["id"], "sendAt": in_ms(300) });
    call("mail.send", send).await.unwrap();
    core.flush(&id).await.unwrap();
    assert_eq!(core.outbox(&id).unwrap().len(), 1, "not yet");
    assert!(core.has_undoable());
    assert_eq!(core.next_due(&mut since).await, std::slice::from_ref(&id));
    let next = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        core.next_due(&mut since),
    );
    assert!(next.await.is_err(), "told once");
}

#[tokio::test]
async fn a_message_held_back_goes_out_at_once_when_asked_or_when_the_app_quits() {
    let (core, id, draft, dir) = account_with_draft("now", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let writer = addon(r#"["mail:write", "mail:send"]"#);
    let at = |ms: i64| {
        let at = Timestamp::now().as_millisecond() + ms;
        Timestamp::from_millisecond(at).unwrap().to_string()
    };
    let send = async |draft: &str, at: String| {
        let params = serde_json::json!({ "account": id.0, "draft": draft, "sendAt": at });
        core.addon_call(&writer, "mail.send", params).await.unwrap()["id"].clone()
    };

    let entry = send(&draft, at(86_400_000)).await;
    core.send_undoable().await;
    assert_eq!(
        core.outbox(&id).unwrap().len(),
        1,
        "quitting leaves it for tomorrow"
    );
    let now = serde_json::json!({ "account": id.0, "id": entry });
    core.addon_call(&writer, "mail.retrySend", now)
        .await
        .unwrap();
    assert!(core.outbox(&id).unwrap().is_empty());

    let params = serde_json::json!({ "account": id.0, "message": draft_message() });
    let next = core
        .addon_call(&writer, "mail.saveDraft", params)
        .await
        .unwrap();
    send(next["id"].as_str().unwrap(), at(8_000)).await;
    core.send_undoable().await;
    assert!(core.outbox(&id).unwrap().is_empty());
}

#[tokio::test]
async fn a_dropped_file_is_attached_under_a_safe_name() {
    let (core, id, draft, dir) = account_with_draft("dropped", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let writer = addon(r#"["mail:write"]"#);
    let attach = |content: &str| {
        let from = serde_json::json!({ "name": "../a.pdf", "content": content });
        let params = serde_json::json!({ "account": id.0, "draft": draft, "from": from });
        core.addon_call(&writer, "mail.attach", params)
    };

    let files = attach("SGVsbG8=").await.unwrap();
    let broken = attach("not base64!").await;

    assert_eq!(files[0]["name"], "a.pdf");
    assert_eq!(files[0]["type"], "application/pdf");
    assert_eq!(files[0]["size"], 5);
    assert!(matches!(broken, Err(Error::InvalidParams(_))));
}

#[tokio::test]
async fn a_list_is_left_only_when_asked_and_the_way_it_offers() {
    let one_click = "POST https://lists.example.com/u?id=1";
    let server = FakeServer::default().route(one_click, 200, None, "").route(
        one_click,
        302,
        Some("/confirm"),
        "",
    );
    let (core, id, _, dir) = account_with_draft("lists", server).await;
    std::fs::remove_dir_all(dir).unwrap();
    let addon = addon(r#"["mail:read", "mail:send"]"#);
    let call = |method: &'static str, email: &str| {
        let params = serde_json::json!({ "account": id.0, "email": email });
        core.addon_call(&addon, method, params)
    };
    let asked = || {
        let requests = core.http.requests();
        requests
            .into_iter()
            .filter(|(r, _)| r == one_click)
            .collect::<Vec<_>>()
    };

    let ways = [
        (
            "list",
            serde_json::json!({ "how": "one-click", "target": "lists.example.com" }),
        ),
        (
            "page",
            serde_json::json!({ "how": "web", "target": "lists.example.com" }),
        ),
        (
            "address",
            serde_json::json!({ "how": "mail", "target": "leave@example.com" }),
        ),
        ("m1", serde_json::Value::Null),
    ];
    for (email, way) in ways {
        assert_eq!(call("mail.canUnsubscribe", email).await.unwrap(), way);
    }
    let before = asked().len();
    let done = call("mail.unsubscribe", "list").await.unwrap();
    let refused = call("mail.unsubscribe", "list").await;
    let page = call("mail.unsubscribe", "page").await.unwrap();
    let message = call("mail.unsubscribe", "address").await.unwrap();

    assert_eq!(before, 0);
    assert_eq!(done, serde_json::json!({}));
    // The account's credentials stay here.
    assert!(
        asked()
            .iter()
            .all(|(_, authorization)| authorization.is_none())
    );
    let bodies = core.http.bodies.lock().unwrap().clone();
    assert!(bodies.contains(&"List-Unsubscribe=One-Click".to_owned()));
    assert!(matches!(refused, Err(Error::HttpStatus(302))));
    assert_eq!(page["open"], "http://lists.example.com/u?id=1");
    assert_eq!(message["message"]["subject"], "leave");
}

/// An account of the test provider with this remote ID.
fn test_account(core: &Core<FakeServer>, remote_id: &str) -> AccountId {
    let id = AccountId(format!("test-{remote_id}"));
    let account = Account {
        id: id.clone(),
        provider: "org.example.files".to_owned(),
        remote_id: remote_id.to_owned(),
        name: "me@example.com".to_owned(),
        server: format!("https://{remote_id}.example.com/"),
        contracts: vec![dockpost_model::Contract {
            name: "mail.store".to_owned(),
            enabled: true,
        }],
    };
    core.cache().upsert_account(&account).unwrap();
    let credentials = Credentials::Basic {
        username: "me".to_owned(),
        password: Secret::new(PASSWORD),
        servers: Vec::new(),
        address: String::new(),
    };
    crate::secrets::store(&id, &credentials).unwrap();
    id
}

#[tokio::test]
async fn recent_messages_are_kept_on_the_device_and_searched_there() {
    let (core, _, _, dir) = account_with_draft("kept", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "recent");
    let find = |query: &str| {
        let found = core
            .search(query, false, &dockpost_model::TimeZone::UTC)
            .unwrap();
        serde_json::to_value(found).unwrap()["emails"]
            .as_array()
            .unwrap()
            .len()
    };

    let report = core.sync_account(&id).await.unwrap();
    assert_eq!(report.emails, 2, "every round of the sync");
    assert!(!core.first_sync(&id).unwrap());
    assert_eq!(find("hidden"), 0);
    core.fetch_bodies(&id).await.unwrap();

    let body = core.body(&id, "r1").await.unwrap().unwrap();
    assert_eq!(
        body.html.as_deref(),
        Some("<p>The <b>hidden</b> words of r1</p>")
    );
    assert_eq!(find("hidden WORDS"), 2);
    assert_eq!(find("hidden subject r2"), 1, "words from body and subject");
    let now = Timestamp::now();
    assert!(
        core.cache()
            .emails_without_body(&id, Timestamp::UNIX_EPOCH, 10)
            .unwrap()
            .is_empty()
    );
    core.cache().drop_bodies(&id, now).unwrap();
    assert_eq!(find("hidden"), 0);
}

#[tokio::test]
async fn the_server_finds_what_is_not_on_the_device() {
    let (core, _, _, dir) = account_with_draft("found", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "recent");
    core.sync_account(&id).await.unwrap();
    let mut read = core.cache().email(&id, "r1").unwrap().unwrap();
    read.flags.seen = true;
    core.cache().upsert_emails(&[read]).unwrap();

    let found = core
        .search_server(&id, "anything", false, &dockpost_model::TimeZone::UTC)
        .await
        .unwrap();

    let found = serde_json::to_value(found).unwrap();
    assert_eq!(found["moreEmails"], false);
    assert_eq!(found["emails"][0]["email"]["id"], "r1");
    assert_eq!(
        found["emails"][0]["email"]["flags"]["seen"], true,
        "the device's copy stays"
    );
    assert_eq!(found["emails"][1]["email"]["id"], "old");
    assert_eq!(subject(&core, &id, "old").as_deref(), Some("Subject old"));
}

#[tokio::test]
async fn a_filter_goes_to_the_server_and_what_does_not_fit_is_dropped() {
    let (core, _, _, dir) = account_with_draft("filtered", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "recent");
    core.sync_account(&id).await.unwrap();
    let utc = dockpost_model::TimeZone::UTC;
    let ids = |found: serde_json::Value| -> Vec<String> {
        let emails = found["emails"].as_array().unwrap().iter();
        emails
            .map(|e| e["email"]["id"].as_str().unwrap().to_owned())
            .collect()
    };

    // The test provider answers any filter with `r1` and `old`.
    let on_server = core.search_server(&id, "subject:old", false, &utc);
    let on_server = serde_json::to_value(on_server.await.unwrap()).unwrap();
    assert_eq!(ids(on_server), ["old"]);
    let nowhere = core.search_server(&id, "subject:old in:nowhere", false, &utc);
    let nowhere = serde_json::to_value(nowhere.await.unwrap()).unwrap();
    assert!(ids(nowhere).is_empty());

    let here = core.search("subject:r2", false, &utc).unwrap();
    assert_eq!(ids(serde_json::to_value(here).unwrap()), ["r2"]);
}

#[tokio::test]
async fn a_message_shows_as_it_was_sent_and_is_saved_as_a_file() {
    let dir = std::env::temp_dir().join(format!("dockpost-source-{}", std::process::id()));
    let source = "Subject: Plans\r\nX-Spam: no\r\n\r\nHi";
    let server = FakeServer::default()
        .route("PROPFIND https://source.example.com/", 200, None, "Jane")
        .route(
            "GET https://source.example.com/source/m1",
            200,
            None,
            source,
        );
    let core = core(server).with_downloads(dir.clone());
    let manifest = "id = \"org.example.source\"\nversion = \"0.1.0\"\n\
                    provides = [\"mail.store\"]\n\
                    [contributes.account]\nsign-in = [\"password\"]";
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    core.install_provider(&package).unwrap();
    let account = core
        .add_account(
            "org.example.source",
            "source.example.com",
            "jane",
            Secret::new(PASSWORD),
        )
        .await
        .unwrap();
    cached(&core, &account.id, "m1", Role::Inbox);
    let mut plans = core.cache().email(&account.id, "m1").unwrap().unwrap();
    plans.subject = "Re: a/b plans".to_owned();
    core.cache().upsert_emails(&[plans]).unwrap();
    let reader = addon(r#"["mail:read"]"#);
    let call = |method: &'static str, email: &str| {
        let params = serde_json::json!({ "account": account.id.0, "email": email });
        core.addon_call(&reader, method, params)
    };

    let shown = call("mail.source", "m1").await.unwrap();
    assert_eq!(
        shown,
        serde_json::json!({ "text": source, "complete": true })
    );
    let bytes = call("mail.source", "raw").await.unwrap();
    assert_eq!(bytes["text"], "Subject: raw\r\n\r\ncaf\u{fffd}\r\n");
    assert!(call("mail.source", "gone").await.unwrap().is_null());
    let saved = call("mail.saveMessage", "m1").await.unwrap();
    assert_eq!(
        saved["path"],
        dir.join("Re a-b plans.eml").to_str().unwrap()
    );
    assert_eq!(
        std::fs::read(dir.join("Re a-b plans.eml")).unwrap(),
        source.as_bytes()
    );
    assert!(call("mail.saveMessage", "gone").await.is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_change_still_waiting_outlives_an_older_answer_of_the_server() {
    let core = core(FakeServer::default());
    let id = test_account(&core, "me");
    for email in ["moved", "other"] {
        cached(&core, &id, email, Role::Inbox);
    }
    let cache = core.cache();
    let emails = |ids: [&str; 2]| ids.map(|e| cache.email(&id, e).unwrap().unwrap());
    let mut answer = emails(["moved", "other"]);
    let change =
        r#"{"email":"moved","mailboxes":["archive"],"seen":true,"flagged":null,"before":null}"#;
    cache.enqueue(&id, "update", change).unwrap();

    outbox::keep_queued(&cache, &id, &mut answer).unwrap();

    assert_eq!(answer[0].mailboxes, ["archive"]);
    assert!(answer[0].flags.seen);
    assert_eq!(answer[1].mailboxes, ["inbox"]);

    let entry = cache.outbox(&id).unwrap()[0].id;
    cache.attempt_failed(entry, "refused", true).unwrap();
    let mut answer = emails(["moved", "other"]);
    outbox::keep_queued(&cache, &id, &mut answer).unwrap();
    assert_eq!(answer[0].mailboxes, ["inbox"], "a refused change is over");
}

/// An email of the account `me`, a moment old, in a mailbox called like its role.
fn cached(core: &Core<FakeServer>, id: &AccountId, email: &str, role: Role) {
    let mailbox = format!("{role:?}").to_lowercase();
    let mut cache = core.cache();
    cache
        .upsert_mailboxes(&[Mailbox {
            account: id.clone(),
            remote_id: mailbox.clone(),
            name: mailbox.clone(),
            parent: None,
            role: Some(role),
            sort_order: 0,
            total: 0,
            unread: 0,
        }])
        .unwrap();
    let email = Email {
        account: id.clone(),
        remote_id: email.to_owned(),
        thread: "talk".to_owned(),
        mailboxes: vec![mailbox],
        flags: Default::default(),
        from: Vec::new(),
        to: Vec::new(),
        subject: format!("Subject {email}"),
        received_at: Timestamp::now(),
        preview: String::new(),
        size: 0,
        has_attachment: true,
    };
    cache.upsert_emails(&[email]).unwrap();
}

fn with_files() -> FakeServer {
    let server = "GET https://me.example.com/files";
    FakeServer::default()
        .route(&format!("{server}/pictured"), 200, None, "%PDF")
        .route(&format!("{server}/logo"), 200, None, "PNG")
}

#[tokio::test]
async fn an_image_inside_a_message_shows_in_its_place_and_not_among_the_attachments() {
    let (core, _, _, dir) = account_with_draft("pictured", with_files()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "me");
    let reader = addon(r#"["mail:read"]"#);
    let email = serde_json::json!({ "account": id.0, "email": "pictured" });

    let message = core.addon_call(&reader, "mail.message", email.clone());
    let url = message.await.unwrap()["url"].as_str().unwrap().to_owned();
    let token = url.rsplit('/').next().unwrap();
    let html = core.rendered(token).unwrap().html;
    let encoded = html.split(&format!("{url}/")).nth(1).unwrap();
    let content_id = render::content_id(encoded.split('"').next().unwrap()).unwrap();

    let image = core.embedded_image(token, &content_id).await.unwrap();
    assert_eq!(image, Some(("image/png".to_owned(), b"PNG".to_vec())));
    let other = core.embedded_image(token, "other").await.unwrap();
    assert_eq!(other, None);
    let guessed = core.embedded_image("guessed", &content_id).await.unwrap();
    assert_eq!(guessed, None);

    let listed = core.addon_call(&reader, "mail.attachments", email).await;
    let listed = listed.unwrap();
    assert_eq!(listed[0]["embedded"], false);
    assert_eq!(listed[1]["embedded"], true);
}

#[tokio::test]
async fn a_draft_from_elsewhere_goes_on_here_and_keeps_its_files_on_the_server() {
    let (core, _, _, dir) = account_with_draft("elsewhere", with_files()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "me");
    cached(&core, &id, "first", Role::Inbox);
    // Later than what it answers, and without the draft flag, which not every client sets.
    std::thread::sleep(std::time::Duration::from_millis(5));
    cached(&core, &id, "pictured", Role::Drafts);
    let writer = addon(r#"["mail:read", "mail:write"]"#);
    let call = |method: &'static str, params| core.addon_call(&writer, method, params);
    let edit = |email: &str| serde_json::json!({ "account": id.0, "email": email });
    let drafts = || async {
        let account = serde_json::json!({ "account": id.0 });
        call("mail.drafts", account).await.unwrap()
    };

    let received = call("mail.editDraft", edit("first")).await;
    assert!(matches!(received, Err(Error::InvalidParams(_))));

    let opened = call("mail.editDraft", edit("pictured")).await.unwrap();
    let again = call("mail.editDraft", edit("pictured")).await.unwrap();
    assert_eq!(opened, again, "one draft, however often it is opened");
    let draft = drafts().await[0].clone();
    assert_eq!(draft["remoteId"], "pictured");
    assert_eq!(draft["saved"], true);
    let message = &draft["message"];
    assert_eq!(message["subject"], "Subject pictured");
    assert_eq!(message["to"][0]["email"], "to@example.com");
    assert_eq!(message["cc"][0]["email"], "cc@example.com");
    assert_eq!(message["text"], "Look:");
    assert_eq!(message["replyToEmail"], "first");
    let names: Vec<_> = draft["files"].as_array().unwrap().iter().collect();
    assert_eq!(names.len(), 2);
    assert_eq!(names[1]["name"], "logo.png");

    // Changed here, it stays here: the server's copy has the files.
    let changed = serde_json::json!({
        "account": id.0, "draft": opened["id"],
        "message": { "to": [], "subject": "Changed", "text": "More" },
    });
    call("mail.saveDraft", changed.clone()).await.unwrap();
    let draft = drafts().await[0].clone();
    assert_eq!(draft["saved"], false);
    assert_eq!(draft["remoteId"], "pictured");
    let keep = serde_json::json!({
        "account": id.0, "draft": opened["id"], "keepOnServer": true,
    });
    let refused = call("mail.discardDraft", keep.clone()).await;
    assert!(
        matches!(refused, Err(Error::InvalidParams(_))),
        "changes are not dropped"
    );

    // Without files there is nothing to lose: the server gets the new version.
    for file in draft["files"].as_array().unwrap() {
        let detach =
            serde_json::json!({ "account": id.0, "draft": opened["id"], "file": file["id"] });
        call("mail.detach", detach).await.unwrap();
    }
    call("mail.saveDraft", changed).await.unwrap();
    let draft = drafts().await[0].clone();
    assert_eq!(draft["saved"], true);
    assert_eq!(draft["remoteId"], "text");

    call("mail.discardDraft", keep).await.unwrap();
    assert_eq!(drafts().await, serde_json::json!([]));
}

#[tokio::test]
async fn only_unread_mail_that_comes_after_the_first_sync_is_news() {
    let (core, _, _, dir) = account_with_draft("news", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "me");
    let news = || -> Vec<String> {
        let new = core.new_mail(&id).unwrap();
        new.into_iter().map(|e| e.remote_id).collect()
    };
    let now = Timestamp::now().as_second();
    let received = |email: &str, seconds: i64, seen: bool, role| {
        cached(&core, &id, email, role);
        let mut cache = core.cache();
        let mut email = cache.email(&id, email).unwrap().unwrap();
        email.received_at = Timestamp::from_second(now + seconds).unwrap();
        email.flags.seen = seen;
        cache.upsert_emails(&[email]).unwrap();
    };

    received("before", -60, false, Role::Inbox);
    assert_eq!(news(), [""; 0], "what was there is no news");
    received("new", -20, false, Role::Inbox);
    received("read", -19, true, Role::Inbox);
    received("junk", -18, false, Role::Junk);
    received("backlog", -86_400, false, Role::Inbox);
    assert_eq!(news(), ["new"]);
    assert_eq!(news(), [""; 0], "told once");

    // Servers count in seconds, and one with a wrong clock must not hide what follows.
    received("ahead", 86_400, false, Role::Inbox);
    assert_eq!(news(), ["ahead"]);
    received("same second", -20, false, Role::Inbox);
    assert_eq!(news(), ["same second"]);
    assert_eq!(news(), [""; 0], "told once");
}

#[tokio::test]
async fn an_older_provider_names_no_recipients_and_no_way_to_unsubscribe() {
    let mut core = core(FakeServer::default());
    core.install(older_provider());
    let account = Account {
        id: AccountId("old".to_owned()),
        provider: "org.example.older".to_owned(),
        remote_id: "me".to_owned(),
        name: "me@old.example.com".to_owned(),
        server: "https://old.example.com/".to_owned(),
        contracts: vec![dockpost_model::Contract {
            name: "mail.store".to_owned(),
            enabled: true,
        }],
    };
    core.cache().upsert_account(&account).unwrap();
    crate::secrets::store(
        &account.id,
        &Credentials::Basic {
            username: "me".to_owned(),
            password: Secret::new(PASSWORD),
            servers: Vec::new(),
            address: String::new(),
        },
    )
    .unwrap();

    let recipients = core
        .addon_call(
            &addon(r#"["mail:read"]"#),
            "mail.recipients",
            serde_json::json!({ "account": "old", "email": "m1" }),
        )
        .await
        .unwrap();
    let way = core
        .addon_call(
            &addon(r#"["mail:read"]"#),
            "mail.canUnsubscribe",
            serde_json::json!({ "account": "old", "email": "list" }),
        )
        .await
        .unwrap();

    assert!(recipients.is_null() && way.is_null());
}

#[tokio::test]
async fn an_email_is_removed_for_good_and_comes_back_if_the_server_refuses() {
    let (core, id, _, dir) = account_with_draft("remove", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let email = |remote_id: &str| dockpost_model::Email {
        account: id.clone(),
        remote_id: remote_id.to_owned(),
        thread: remote_id.to_owned(),
        mailboxes: vec!["trash".to_owned()],
        flags: dockpost_model::Flags::default(),
        from: Vec::new(),
        to: Vec::new(),
        subject: "Old".to_owned(),
        received_at: "2026-12-01T09:00:00Z".parse().unwrap(),
        preview: String::new(),
        size: 1,
        has_attachment: false,
    };
    core.cache()
        .upsert_mailboxes(&[Mailbox {
            account: id.clone(),
            remote_id: "trash".to_owned(),
            name: "Trash".to_owned(),
            parent: None,
            role: None,
            sort_order: 0,
            total: 2,
            unread: 2,
        }])
        .unwrap();
    core.cache()
        .upsert_emails(&[email("e1"), email("kept")])
        .unwrap();
    let writer = addon(r#"["mail:write"]"#);
    let of = |email: &str| serde_json::json!({ "account": id.0, "email": email });

    let reader = core
        .addon_call(&addon(r#"["mail:read"]"#), "mail.remove", of("e1"))
        .await;
    core.addon_call(&writer, "mail.remove", of("e1"))
        .await
        .unwrap();
    let refusal = core.addon_call(&writer, "mail.remove", of("kept")).await;

    assert!(matches!(reader, Err(Error::NotPermitted(_))));
    assert!(refusal.unwrap_err().to_string().contains("keeps it"));
    assert!(core.cache().email(&id, "e1").unwrap().is_none());
    let kept = core.cache().email(&id, "kept").unwrap().unwrap();
    assert_eq!(kept.mailboxes, ["trash"]);
    let trash = &core.cache().mailboxes(&id).unwrap()[0];
    assert_eq!((trash.total, trash.unread), (1, 1));
}

#[tokio::test]
async fn a_forwarded_email_hands_its_attachments_to_the_draft() {
    let file = "GET https://forward.example.com/files/m1";
    let server = FakeServer::default().route(file, 200, None, "%PDF");
    let (core, id, draft, dir) = account_with_draft("forward", server).await;
    std::fs::remove_dir_all(dir).unwrap();
    let writer = addon(r#"["mail:write"]"#);
    let attach = |email: &str| {
        serde_json::json!({
            "account": id.0, "draft": draft, "from": { "account": id.0, "email": email }
        })
    };

    let files = core
        .addon_call(&writer, "mail.attach", attach("m1"))
        .await
        .unwrap();
    let elsewhere = core
        .addon_call(&writer, "mail.attach", attach("elsewhere"))
        .await;

    assert_eq!(files[0]["name"], "report.pdf");
    assert_eq!(files[0]["type"], "application/pdf");
    assert!(matches!(elsewhere, Err(Error::NotPermitted(_))));
    assert_eq!(core.draft_files(&id, &draft).unwrap().len(), 1);
}

fn written(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[tokio::test]
async fn files_wait_with_their_message_and_are_uploaded_as_the_provider_says() {
    let upload = "POST https://upload.example.com/upload";
    let server = FakeServer::default()
        .route(upload, 0, None, "")
        .route(upload, 507, None, "")
        .route(upload, 200, None, "");
    let (core, id, draft, dir) = account_with_draft("upload", server).await;
    let sender = addon(r#"["mail:read", "mail:write", "mail:send"]"#);
    let of_draft = serde_json::json!({ "account": id.0, "draft": draft });
    let account = serde_json::json!({ "account": id.0 });
    let paths = [
        written(&dir, "a.txt", "one"),
        written(&dir, "b.bin9", "two"),
    ];
    core.attach_files(&id, &draft, &paths).await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let drafts = core
        .addon_call(&sender, "mail.drafts", account.clone())
        .await
        .unwrap();
    let offline = core
        .addon_call(&sender, "mail.send", of_draft.clone())
        .await
        .unwrap();
    let refused = core.flush(&id).await.unwrap();
    let outbox = core.outbox(&id).unwrap();
    core.resolve(&id, outbox[0].id, true).await.unwrap();
    let back = core.cache().drafts(&id).unwrap().remove(0).id;
    let kept = core.draft_files(&id, &back).unwrap().len();
    let sent = core
        .addon_call(
            &sender,
            "mail.send",
            serde_json::json!({ "account": id.0, "draft": back }),
        )
        .await
        .unwrap();

    let files = &drafts[0]["files"];
    assert_eq!(files[0]["name"], "a.txt");
    assert_eq!(files[0]["type"], "text/plain");
    assert_eq!(files[0]["size"], 3);
    assert_eq!(files[1]["type"], "application/octet-stream");
    assert_eq!(offline["queued"], true, "a lost connection keeps it");
    assert!(matches!(&refused[0], Error::Provider(reason) if reason.contains("507")));
    assert_eq!(kept, 2, "editing a refused message keeps its files");
    assert_eq!(sent["queued"], false);
    let bodies = core.http.bodies.lock().unwrap();
    assert_eq!(
        bodies[bodies.len() - 2..],
        ["a.txt|one|b25l", "b.bin9|two|dHdv"]
    );
    let headers = core.http.headers.lock().unwrap();
    assert_eq!(
        headers[headers.len() - 2],
        [("content-type".to_owned(), "text/plain".to_owned())]
    );
    assert!(
        core.http.requests().last().unwrap().1.is_some(),
        "the account's origin gets its credentials"
    );
}

#[tokio::test]
async fn an_upload_stays_within_what_the_provider_may_do() {
    let server =
        FakeServer::default().route("POST https://bounds.example.com/upload", 200, None, "");
    let (core, id, draft, dir) = account_with_draft("bounds", server).await;
    let sender = addon(r#"["mail:read", "mail:write", "mail:send"]"#);
    let mut reasons = Vec::new();
    for name in ["elsewhere", "beyond", "endless"] {
        let message = serde_json::json!({ "account": id.0, "message": draft_message() });
        let saved = core
            .addon_call(&sender, "mail.saveDraft", message)
            .await
            .unwrap();
        let draft = saved["id"].as_str().unwrap();
        let path = written(&dir, name, "x");
        core.attach_files(&id, draft, &[path]).await.unwrap();
        let error = core
            .addon_call(
                &sender,
                "mail.send",
                serde_json::json!({ "account": id.0, "draft": draft }),
            )
            .await
            .unwrap_err();
        assert!(!error.is_temporary(), "{error}");
        reasons.push(error.to_string());
    }
    // Sparse: it takes no room on the disk.
    let large = dir.join("large");
    let file = std::fs::File::create(&large).unwrap();
    file.set_len(50_000_001).unwrap();
    let small = written(&dir, "small", "x");
    let too_large = core.attach_files(&id, &draft, &[small, large]).await;

    assert!(reasons[0].contains("may not reach"), "{}", reasons[0]);
    assert!(!reasons[0].contains("t0k3n"), "{}", reasons[0]);
    assert!(reasons[1].contains("bytes no file has"), "{}", reasons[1]);
    assert!(reasons[2].contains("more than 1000"), "{}", reasons[2]);
    assert!(matches!(too_large, Err(Error::FilesTooLarge(50))));
    assert!(core.draft_files(&id, &draft).unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn files_move_between_drafts_but_not_to_an_account_that_cannot_send_them() {
    let (core, id, draft, dir) = account_with_draft("move", FakeServer::default()).await;
    let writer = addon(r#"["mail:write"]"#);
    let call = |method: &'static str, params| core.addon_call(&writer, method, params);
    core.attach_files(&id, &draft, &[written(&dir, "a.txt", "one")])
        .await
        .unwrap();
    let message = serde_json::json!({ "account": id.0, "message": draft_message() });
    let other = call("mail.saveDraft", message).await.unwrap()["id"].clone();
    let from = serde_json::json!({ "account": id.0, "draft": draft });

    // Its provider is from before 1.3.
    let older = AccountId("older".to_owned());
    core.cache()
        .upsert_account(&Account {
            id: older.clone(),
            provider: "org.example.older".to_owned(),
            remote_id: "o".to_owned(),
            name: "older".to_owned(),
            server: "https://older.example.com/".to_owned(),
            contracts: Vec::new(),
        })
        .unwrap();
    core.providers
        .write()
        .unwrap()
        .push(std::sync::Arc::new(older_provider()));
    core.cache()
        .put_draft(&dockpost_cache::Draft {
            id: "o1".to_owned(),
            account: older.clone(),
            message: draft_message().to_string(),
            remote_id: None,
            saved: true,
            updated_at_ms: 1,
        })
        .unwrap();
    let refused = call(
        "mail.attach",
        serde_json::json!({ "account": "older", "draft": "o1", "from": from }),
    )
    .await;
    let dropped = call(
        "mail.attach",
        serde_json::json!({ "account": id.0, "draft": draft, "from": "drop" }),
    )
    .await;
    let dialog = call(
        "mail.attach",
        serde_json::json!({ "account": "older", "draft": "o1", "from": "dialog" }),
    )
    .await;
    let still = core.draft_files(&id, &draft).unwrap().len();

    let moved = call(
        "mail.attach",
        serde_json::json!({ "account": id.0, "draft": other, "from": from }),
    )
    .await
    .unwrap();
    let left = core.draft_files(&id, &draft).unwrap().len();
    let detached = call(
        "mail.detach",
        serde_json::json!({ "account": id.0, "draft": other, "file": moved[0]["id"] }),
    )
    .await
    .unwrap();
    let reader = core
        .addon_call(
            &addon(r#"["mail:read"]"#),
            "mail.attach",
            serde_json::json!({ "account": id.0, "draft": other, "from": "dialog" }),
        )
        .await;

    assert!(matches!(refused, Err(Error::FilesUnsupported)));
    assert!(matches!(dialog, Err(Error::FilesUnsupported)));
    assert_eq!(
        dropped.unwrap().as_array().unwrap().len(),
        still,
        "the app attaches them, and then the answer lists what the draft holds"
    );
    assert_eq!((still, left), (1, 0));
    assert_eq!(moved[0]["name"], "a.txt");
    assert_eq!(detached, serde_json::json!([]));
    assert!(matches!(reader, Err(Error::NotPermitted(_))));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A provider whose `mail-files` does not count, as if built before provider 1.3.
fn older_provider() -> addons::Provider<FakeServer> {
    let component = wasmtime::component::Component::new(addons::engine(), TEST_PROVIDER).unwrap();
    let manifest = "id = \"org.example.older\"\nversion = \"0.1.0\"\nprovides = [\"mail.store\"]";
    let mut provider =
        addons::Provider::load(manifest, &component, addons::Limits::PROVIDER).unwrap();
    provider.forget_sending();
    provider
}

#[tokio::test]
async fn outlook_attachments_are_listed_and_saved_but_attached_messages_are_not() {
    let dir = std::env::temp_dir().join(format!("dockpost-graph-files-{}", std::process::id()));
    let message = format!("{GRAPH}/me/messages/AAMk1/attachments");
    let listed = serde_json::json!({ "value": [
        { "@odata.type": "#microsoft.graph.fileAttachment", "id": "AAMkAtt=",
          "name": "minutes.pdf", "contentType": "application/pdf", "size": 4 },
        { "@odata.type": "#microsoft.graph.itemAttachment", "id": "AAMkItem",
          "name": "Fwd: lunch", "contentType": null, "size": 900 }
    ]});
    let server = graph_server()
        .route(&format!("GET {message}"), 200, None, &listed.to_string())
        .route(
            &format!("GET {message}/AAMkAtt%3D/$value"),
            200,
            None,
            "%PDF",
        );
    let (core, account) = graph_account(server).await;
    let core = core.with_downloads(dir.clone());
    let reader = addon(r#"["mail:read"]"#);
    let email = serde_json::json!({ "account": account.id.0, "email": "AAMk1" });

    let attachments = core
        .addon_call(&reader, "mail.attachments", email.clone())
        .await
        .unwrap();
    let saved = core
        .addon_call(
            &reader,
            "mail.saveAttachment",
            serde_json::json!({ "account": account.id.0, "email": "AAMk1", "attachment": "AAMkAtt=" }),
        )
        .await
        .unwrap();

    assert_eq!(
        attachments,
        serde_json::json!([{ "id": "AAMkAtt=", "name": "minutes.pdf", "type": "application/pdf", "size": 4, "embedded": false, "opens": false }])
    );
    assert_eq!(saved["path"], dir.join("minutes.pdf").to_str().unwrap());
    assert_eq!(std::fs::read(dir.join("minutes.pdf")).unwrap(), b"%PDF");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn messages_carry_the_name_the_user_set() {
    let (core, id, _, dir) = account_with_draft("identity", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let mut account = core.account(&id).unwrap();
    account.name = "jane@example.com".to_owned();
    assert!(core.named_sender(&account).unwrap().is_none(), "none set");

    let identity = Identity {
        name: " Jane\r\nBcc: x ".to_owned(),
        signature: "Jane\n\n".to_owned(),
    };
    core.set_identity(&id, &identity).unwrap();

    let from = core.named_sender(&account).unwrap().unwrap();
    assert_eq!(from.name.as_deref(), Some("Jane  Bcc: x"), "one line");
    assert_eq!(from.email, "jane@example.com");
    account.name = "jane".to_owned();
    assert!(core.named_sender(&account).unwrap().is_none(), "no address");
    account.contracts = vec![dockpost_model::Contract {
        name: "mail.store".to_owned(),
        enabled: true,
    }];
    core.cache().upsert_account(&account).unwrap();
    let accounts = core
        .addon_call(
            &addon(r#"["mail:read"]"#),
            "mail.accounts",
            serde_json::Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(accounts[0]["senderName"], "Jane  Bcc: x");
    assert_eq!(accounts[0]["signature"], "Jane");
}

fn folder(account: &AccountId, id: &str, parent: Option<&str>, role: Option<Role>) -> Mailbox {
    Mailbox {
        account: account.clone(),
        remote_id: id.to_owned(),
        name: id.to_owned(),
        parent: parent.map(str::to_owned),
        role,
        sort_order: 0,
        total: 0,
        unread: 0,
    }
}

#[tokio::test]
async fn folders_change_at_once_and_go_through_the_trash() {
    let (core, _, _, dir) = account_with_draft("folders", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "me");
    core.cache()
        .upsert_mailboxes(&[
            folder(&id, "inbox", None, Some(Role::Inbox)),
            folder(&id, "trash", None, Some(Role::Trash)),
            folder(&id, "work", None, None),
            folder(&id, "plans", Some("work"), None),
        ])
        .unwrap();
    let writer = addon(r#"["mail:write"]"#);
    let call = |method: &'static str, mut params: serde_json::Value| {
        params["account"] = id.0.clone().into();
        core.addon_call(&writer, method, params)
    };
    let parent = |folder: &str| {
        let folders = core.cache().mailboxes(&id).unwrap();
        let found = folders.into_iter().find(|f| f.remote_id == folder);
        found.map(|f| (f.name, f.parent))
    };

    let create = serde_json::json!({ "name": " Trips ", "parent": "work" });
    let created = call("mail.createFolder", create).await.unwrap();
    assert_eq!(created, serde_json::json!({ "id": "id-Trips" }));
    let trips = Some(("Trips".to_owned(), Some("work".to_owned())));
    assert_eq!(parent("id-Trips"), trips);
    // Only a new name: the folder stays where it is.
    let rename = serde_json::json!({ "mailbox": "plans", "name": "Ideas" });
    call("mail.updateFolder", rename).await.unwrap();
    let ideas = Some(("Ideas".to_owned(), Some("work".to_owned())));
    assert_eq!(parent("plans"), ideas);
    let to_top = serde_json::json!({ "mailbox": "plans", "parent": null });
    call("mail.updateFolder", to_top).await.unwrap();
    assert_eq!(parent("plans"), Some(("Ideas".to_owned(), None)));

    for refused in [
        serde_json::json!({ "mailbox": "inbox", "name": "Mine" }),
        serde_json::json!({ "mailbox": "work", "name": " " }),
        serde_json::json!({ "mailbox": "work", "parent": "work" }),
        serde_json::json!({ "mailbox": "work", "parent": "id-Trips" }),
        serde_json::json!({ "mailbox": "work", "parent": "nowhere" }),
    ] {
        let error = call("mail.updateFolder", refused.clone()).await;
        assert!(
            matches!(error, Err(Error::InvalidParams(_))),
            "{refused}: {error:?}"
        );
    }
    let inbox = call(
        "mail.removeFolder",
        serde_json::json!({ "mailbox": "inbox" }),
    );
    assert!(matches!(inbox.await, Err(Error::InvalidParams(_))));

    let work = serde_json::json!({ "mailbox": "work" });
    let removed = call("mail.removeFolder", work.clone()).await.unwrap();
    assert_eq!(removed, serde_json::json!({ "gone": false }));
    let in_trash = Some(("work".to_owned(), Some("trash".to_owned())));
    assert_eq!(parent("work"), in_trash);
    let removed = call("mail.removeFolder", work).await.unwrap();
    assert_eq!(removed, serde_json::json!({ "gone": true }));
    assert_eq!((parent("work"), parent("id-Trips")), (None, None));
    assert!(parent("plans").is_some());
}

#[tokio::test]
async fn rules_reach_the_provider_only_when_they_make_sense() {
    let (core, _, _, dir) = account_with_draft("rules", FakeServer::default()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "me");
    core.cache()
        .upsert_mailboxes(&[folder(&id, "news", None, None)])
        .unwrap();
    let writer = addon(r#"["mail:read", "mail:write"]"#);

    let listed = core.addon_call(
        &writer,
        "mail.rules",
        serde_json::json!({ "account": id.0 }),
    );
    let listed = listed.await.unwrap();
    assert_eq!(listed["others"], true);
    let mut rule = listed["rules"][0].clone();
    assert_eq!(rule["moveTo"], "news");

    let save = |rule: serde_json::Value| {
        let params = serde_json::json!({ "account": id.0, "rule": rule });
        core.addon_call(&writer, "mail.saveRule", params)
    };
    rule["from"] = serde_json::json!([" news@example.com ", ""]);
    save(rule.clone()).await.unwrap();
    for (field, value) in [
        ("from", serde_json::json!([" "])),
        ("from", serde_json::json!(["a\r\nb"])),
        ("moveTo", serde_json::json!(null)),
        ("moveTo", serde_json::json!("nowhere")),
    ] {
        let mut wrong = rule.clone();
        wrong[field] = value;
        let error = save(wrong).await;
        assert!(
            matches!(error, Err(Error::InvalidParams(_))),
            "{field}: {error:?}"
        );
    }
}

#[tokio::test]
async fn a_printed_message_has_its_head_above_it_as_plain_text() {
    let (core, _, _, dir) = account_with_draft("printed", with_files()).await;
    std::fs::remove_dir_all(dir).unwrap();
    let id = test_account(&core, "me");
    let params = serde_json::json!({
        "account": id.0,
        "email": "pictured",
        "title": "Plans <b>now</b>",
        "lines": ["From: Jane <jane@example.com>"],
    });

    let reader = addon(r#"["mail:read"]"#);
    let printed = core.addon_call(&reader, "mail.print", params);
    let url = printed.await.unwrap()["url"].as_str().unwrap().to_owned();

    let html = core.rendered(url.rsplit('/').next().unwrap()).unwrap().html;
    let head = html.find("Plans&#32;&lt;b&gt;now").unwrap();
    assert!(
        html.contains("From:&#32;Jane&#32;&lt;jane@example.com&gt;"),
        "{html}"
    );
    assert!(head < html.find("Look: <img").unwrap());
}

const IMAP: Script = &[
    ("TLS imap.example.com", "* OK hello\r\n"),
    (
        "d2 CAPABILITY",
        "* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\nd2 OK\r\n",
    ),
    ("d3 AUTHENTICATE PLAIN", "+ \r\n"),
    ("AGphbmVAZXhhbXBsZS5jb20AcGEic3M=", "d3 OK in\r\n"),
];
const SMTP: Script = &[
    ("TLS smtp.example.com", "220-hello\r\n220 there\r\n"),
    (
        "EHLO [127.0.0.1]",
        "250-smtp.example.com\r\n250-SIZE 1000\r\n250 AUTH LOGIN PLAIN\r\n",
    ),
    ("AUTH PLAIN AGphbmVAZXhhbXBsZS5jb20AcGEic3M=", "235 in\r\n"),
];
const SERVERS: [(&str, &str); 2] = [
    ("imap", "imaps://IMAP.example.com"),
    ("smtp", "smtps://smtp.example.com:465"),
];

/// A core with the test provider and these servers, and an account that signed in at them.
async fn mail_account(imap: Script, smtp: Script) -> (Core<FakeServer>, Result<Account, Error>) {
    let server = FakeServer::default()
        .script("imap.example.com:993", imap)
        .script("imap.example.com:143", imap)
        .script("smtp.example.com:465", smtp)
        .script("smtp.example.com:587", smtp);
    mail_account_at(server, &SERVERS).await
}

async fn mail_account_at(
    server: FakeServer,
    servers: &[(&str, &str)],
) -> (Core<FakeServer>, Result<Account, Error>) {
    let core = mail_core(server);
    let account = core
        .add_account_with_servers(
            "org.example.files",
            servers,
            "jane@example.com",
            "jane@example.com",
            Secret::new("pa\"ss"),
        )
        .await;
    (core, account)
}

/// A core with a provider that speaks IMAP and SMTP.
fn mail_core(server: FakeServer) -> Core<FakeServer> {
    let core = core(server);
    let manifest = "id = \"org.example.files\"\nversion = \"0.1.0\"\n\
                    provides = [\"mail.store\"]\nrequires = [\"dockpost.provider ^1.9\"]\n\
                    [contributes.account]\ndiscovery = [\"mail-servers\"]\nsign-in = [\"password\"]\n\
                    [[contributes.account.servers]]\ndomains = [\"known.example\"]\n\
                    imap = \"imaps://imap.known.example\"\nsmtp = \"smtp://out.known.example\"";
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    core.install_provider(&package).unwrap();
    core
}

#[tokio::test]
async fn signs_in_to_imap_and_smtp_before_the_provider_speaks() {
    let (core, account) = mail_account(IMAP, SMTP).await;
    let account = account.unwrap();
    let elsewhere = [SERVERS[0], ("smtp", "smtp://smtp.example.com")];
    let refused = core
        .add_account_with_servers(
            "org.example.files",
            &elsewhere,
            "jane@example.com",
            "jane",
            Secret::new("x"),
        )
        .await;
    let no_smtp = core
        .add_account_with_servers(
            "org.example.files",
            &SERVERS[..1],
            "jane@example.com",
            "jane@example.com",
            Secret::new("pa\"ss"),
        )
        .await;

    assert_eq!(
        account.id.0,
        "org.example.files:imaps://imap.example.com:jane"
    );
    assert_eq!(account.server, "imaps://imap.example.com");
    let heard = core.http.heard.lock().unwrap();
    let scripts = IMAP.iter().chain(SMTP);
    assert!(
        heard
            .iter()
            .zip(scripts)
            .all(|(heard, (expected, _))| heard == expected)
    );
    assert!(refused.is_err());
    let reason = no_smtp.unwrap_err().to_string();
    assert!(reason.contains("no server for smtp"), "{reason}");
    let Credentials::Basic { servers, .. } = secrets::load(&account.id).unwrap() else {
        panic!("a password");
    };
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[1].1.as_str(), "smtps://smtp.example.com:465");
}

/// What signing in comes to when the IMAP server behaves like this; SMTP works.
async fn imap_refusal(scheme: &str, imap: Script) -> (Error, Vec<String>) {
    let server = FakeServer::default()
        .script("imap.example.com:993", imap)
        .script("imap.example.com:143", imap);
    let url = format!("{scheme}://imap.example.com");
    let (core, account) = mail_account_at(server, &[("imap", &url), SERVERS[1]]).await;
    let heard = core.http.heard.lock().unwrap().clone();
    (account.unwrap_err(), heard)
}

#[tokio::test]
async fn never_sends_a_password_without_encryption() {
    let refuses: Script = &[
        ("", "* OK hello\r\n"),
        ("d1 STARTTLS", "d1 NO not here\r\n"),
    ];
    let skips: Script = &[("", "* PREAUTH welcome\r\n")];
    // What comes along with the answer could be anyone's: the core asks again once encrypted.
    let injects: Script = &[
        ("", "* OK hello\r\n"),
        (
            "d1 STARTTLS",
            "d1 OK go\r\n* CAPABILITY IMAP4rev1\r\nd2 OK\r\nd3 OK in\r\n",
        ),
        ("TLS imap.example.com", ""),
        (
            "d2 CAPABILITY",
            "* CAPABILITY IMAP4rev1 LOGINDISABLED\r\nd2 OK\r\n",
        ),
    ];
    for (script, reason) in [
        (refuses, "no encryption"),
        (skips, "PREAUTH"),
        (injects, "no sign-in with a password"),
    ] {
        let (error, heard) = imap_refusal("imap", script).await;
        assert!(error.to_string().contains(reason), "{error}");
        assert!(
            !heard
                .iter()
                .any(|l| l.contains("LOGIN") || l.contains("AUTHENTICATE"))
        );
    }

    let mut plain = SERVERS;
    plain[1].1 = "smtp://smtp.example.com";
    let smtp: Script = &[
        ("", "220 hello\r\n"),
        ("EHLO [127.0.0.1]", "250 AUTH PLAIN\r\n"),
        ("STARTTLS", "502 what?\r\n"),
    ];
    let server = FakeServer::default()
        .script("imap.example.com:993", IMAP)
        .script("smtp.example.com:587", smtp);
    let (_, account) = mail_account_at(server, &plain).await;
    assert!(account.unwrap_err().to_string().contains("no encryption"));
}

#[tokio::test]
async fn switches_to_tls_and_signs_in_the_way_the_server_knows() {
    let imap: Script = &[
        ("", "* OK hello\r\n"),
        ("d1 STARTTLS", "d1 OK go\r\n"),
        ("TLS imap.example.com", ""),
        ("d2 CAPABILITY", "* CAPABILITY IMAP4rev1\r\nd2 OK\r\n"),
        ("d3 LOGIN \"jane@example.com\" \"pa\\\"ss\"", "d3 OK in\r\n"),
    ];
    let smtp: Script = &[
        ("", "220 hello\r\n"),
        ("EHLO [127.0.0.1]", "250 STARTTLS\r\n"),
        ("STARTTLS", "220 go\r\n"),
        ("TLS smtp.example.com", ""),
        ("EHLO [127.0.0.1]", "250 AUTH LOGIN\r\n"),
        ("AUTH LOGIN", "334 VXNlcm5hbWU6\r\n"),
        ("amFuZUBleGFtcGxlLmNvbQ==", "334 UGFzc3dvcmQ6\r\n"),
        ("cGEic3M=", "235 in\r\n"),
    ];
    let server = FakeServer::default()
        .script("imap.example.com:143", imap)
        .script("smtp.example.com:587", smtp);
    let servers = [
        ("imap", "imap://imap.example.com"),
        ("smtp", "smtp://smtp.example.com"),
    ];
    let (_, account) = mail_account_at(server, &servers).await;
    account.unwrap();
}

#[tokio::test]
async fn tells_a_wrong_password_from_a_server_that_is_busy() {
    const WRONG_SAYS: Script = &[
        IMAP[0],
        IMAP[1],
        IMAP[2],
        (IMAP[3].0, "d3 NO [AUTHENTICATIONFAILED] no\r\n"),
    ];
    const BUSY_SAYS: Script = &[
        IMAP[0],
        IMAP[1],
        IMAP[2],
        (IMAP[3].0, "d3 NO [UNAVAILABLE] later\r\n"),
    ];

    let (error, _) = imap_refusal("imaps", WRONG_SAYS).await;
    assert!(matches!(error, Error::Unauthorized), "{error}");
    let (error, _) = imap_refusal("imaps", BUSY_SAYS).await;
    assert!(
        matches!(&error, Error::Unreachable(r) if r.contains("later")),
        "{error}"
    );
    let (_, account) = mail_account_at(FakeServer::default(), &SERVERS).await;
    assert!(matches!(account, Err(Error::Unreachable(_))));
    for bad in [
        "https://imap.example.com",
        "imaps://",
        "imaps://x@y.z",
        "imaps://y.z/a",
        "smtps://y.z",
    ] {
        assert!(connections::url("imap", bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn an_attachment_without_a_url_comes_through_the_provider() {
    const IMAP_SAYS: Script = &[
        IMAP[0],
        IMAP[1],
        IMAP[2],
        IMAP[3],
        ("FETCH m1", "%PDF and more"),
    ];
    let (core, account) = mail_account(IMAP_SAYS, SMTP).await;
    let account = account.unwrap();
    let mut provider = core.start(&account.id).await.unwrap();

    let bytes = provider.attachment_data("m1", "1", 100).await.unwrap();
    let too_large = provider.attachment_data("m1", "1", 5).await;

    assert_eq!(bytes, b"%PDF and more");
    assert!(too_large.is_err());
}

#[tokio::test]
async fn files_go_out_over_the_connection_in_lines_of_base64() {
    const SMTP_SAYS: Script = &[
        SMTP[0],
        SMTP[1],
        SMTP[2],
        (
            "DATA YWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFh",
            "",
        ),
        ("YWFh", "250 taken\r\n"),
    ];
    let (core, account) = mail_account(IMAP, SMTP_SAYS).await;
    let account = account.unwrap();
    let mut provider = core.start(&account.id).await.unwrap();
    let content = [b'a'; 60];
    let read = |_: usize, start: u64, end: u64| Ok(content[start as usize..end as usize].to_vec());
    let message = addons::Outgoing {
        message_id: "1@example.com".to_owned(),
        from: None,
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: String::new(),
        text: String::new(),
        reply_to_email: None,
        draft: None,
    };
    let file = |name: &str| addons::File {
        name: name.to_owned(),
        media_type: "text/plain".to_owned(),
        size: 60,
    };

    let sent = provider
        .submit_files(&message, None, &[file("a")], read)
        .await;
    let beyond = provider
        .submit_files(&message, None, &[file("beyond")], read)
        .await;

    sent.unwrap();
    assert!(
        beyond
            .unwrap_err()
            .to_string()
            .contains("bytes no file has")
    );
}

#[tokio::test]
async fn waits_for_news_and_syncs_when_the_server_listens_and_when_it_tells() {
    const IMAP_SAYS: Script = &[
        IMAP[0],
        IMAP[1],
        IMAP[2],
        IMAP[3],
        ("IDLE", "* 5 EXISTS\r\n"),
        ("never", ""),
    ];
    let (core, account) = mail_account(IMAP_SAYS, SMTP).await;
    let account = account.unwrap();
    let (mut synced, mut connected) = (0, false);
    let mut on_synced = |part: Synced| synced += usize::from(part == Synced::Mail);

    let watching = core.watch_once(&account.id, &mut on_synced, &mut connected);
    let time = std::time::Duration::from_secs(2);
    let ended = tokio::time::timeout(time, watching).await;

    assert!(ended.is_err(), "it goes on waiting");
    assert!(connected);
    assert_eq!(synced, 3, "at the start, once it listens, and for the news");
    assert_eq!(
        core.http
            .heard
            .lock()
            .unwrap()
            .iter()
            .filter(|l| *l == "IDLE")
            .count(),
        1
    );
}

#[tokio::test]
async fn another_smtp_server_is_the_same_account_and_only_this_device_goes_without_tls() {
    // Without `TLS` in the scripts, any attempt to encrypt would end the conversation.
    let (imap, smtp): (Script, Script) = (
        const { &[("", "* OK hello\r\n"), IMAP[1], IMAP[2], IMAP[3]] },
        const { &[("", "220 hello\r\n"), SMTP[1], SMTP[2]] },
    );
    let server = FakeServer::default()
        .script("127.0.0.1:1143", imap)
        .script("127.0.0.1:1587", smtp)
        .script("localhost:587", smtp);
    let servers = [
        ("imap", "imap://127.0.0.1:1143"),
        ("smtp", "smtp://127.0.0.1:1587"),
    ];
    let (core, first) = mail_account_at(server, &servers).await;
    let first = first.unwrap();
    let elsewhere = [servers[0], ("smtp", "smtp://localhost")];
    let password = Secret::new("pa\"ss");
    let again = core
        .add_account_with_servers(
            "org.example.files",
            &elsewhere,
            "jane@example.com",
            "jane@example.com",
            password,
        )
        .await
        .unwrap();

    assert_eq!(first.id.0, "org.example.files:imap://127.0.0.1:1143:jane");
    assert_eq!(first.id, again.id);
    assert_eq!(core.accounts().unwrap().len(), 1);
}

const IMAP_GREETS: Script = &[("TLS imap.example.com", "* OK hello\r\n")];
const MAIL_GREETS: Script = &[
    ("", "220 hello\r\n"),
    ("EHLO [127.0.0.1]", "250 STARTTLS\r\n"),
    ("STARTTLS", "220 go\r\n"),
    ("TLS mail.example.com", ""),
];

/// The servers found, as `imap smtp`.
fn both(found: &[Service]) -> Vec<String> {
    let both = |s: &Service| format!("{} {}", s.server, s.smtp.as_deref().unwrap_or("-"));
    found.iter().map(both).collect()
}

#[tokio::test]
async fn finds_mail_servers_in_the_list_in_the_domains_file_and_at_usual_hosts() {
    let file = r#"<clientConfig><emailProvider>
        <incomingServer type="imap"><hostname>in.example.net</hostname><port>993</port>
        <socketType>SSL</socketType><username>%EMAILLOCALPART%</username></incomingServer>
        <outgoingServer type="smtp"><hostname>out.example.net</hostname><port>465</port>
        <socketType>SSL</socketType></outgoingServer></emailProvider></clientConfig>"#;
    let config = "/.well-known/autoconfig/mail/config-v1.1.xml";
    let core = mail_core(
        FakeServer::default()
            .route(
                &format!("GET https://example.org{config}"),
                302,
                Some("https://auto.example.net/config.xml"),
                "",
            )
            .route("GET https://auto.example.net/config.xml", 200, None, file)
            .route(
                &format!("GET https://plain.example{config}"),
                302,
                Some("http://auto.example.net/config.xml"),
                "",
            )
            .script("imap.example.com:993", IMAP_GREETS)
            .script("mail.example.com:587", MAIL_GREETS),
    );

    let size = std::mem::size_of_val(&core.discover("jane@example.com"));
    assert!(size < 16 << 10, "{size} bytes on the stack");
    let listed = core.discover("jane@Known.example").await.unwrap();
    let published = core.discover("jane@example.org").await.unwrap();
    let guessed = core.discover("jane@example.com").await.unwrap();
    let nothing = core.discover("jane@plain.example").await.unwrap();

    assert_eq!(
        both(&listed),
        ["imaps://imap.known.example smtp://out.known.example"]
    );
    assert_eq!(
        both(&published),
        ["imaps://in.example.net:993 smtps://out.example.net:465"]
    );
    assert_eq!(published[0].username.as_deref(), Some("jane"));
    assert_eq!(
        both(&guessed),
        ["imaps://imap.example.com smtp://mail.example.com"]
    );
    assert_eq!(guessed[0].username, None);
    assert!(nothing.is_empty(), "no redirect away from HTTPS");
    let asked = core.http.requests();
    assert!(asked.iter().all(|(url, _)| !url.contains("jane")));
}

#[tokio::test]
async fn jmap_wins_over_mail_servers() {
    let core = mail_core(
        server("example.com")
            .script("imap.example.com:993", IMAP_GREETS)
            .script("mail.example.com:587", MAIL_GREETS),
    );

    let found = core.discover("jane@example.com").await.unwrap();

    assert_eq!(both(&found), ["https://example.com/.well-known/jmap -"]);
}

#[tokio::test]
async fn finds_the_servers_the_user_names() {
    let core = mail_core(
        FakeServer::default()
            .script("imap.example.com:993", IMAP_GREETS)
            .script("imap.example.com:1993", IMAP_GREETS)
            .script("mail.example.com:587", MAIL_GREETS)
            .script("smtp.example.com:465", SMTP),
    );
    let find = async |server, smtp| both(&core.discover_servers(server, smtp, "").await.unwrap());

    assert_eq!(
        find("IMAP.example.com", "").await,
        ["imaps://imap.example.com smtps://smtp.example.com"]
    );
    assert_eq!(
        find("imap.example.com:1993", "smtp://mail.example.com").await,
        ["imaps://imap.example.com:1993 smtp://mail.example.com"]
    );
    assert!(
        find("imap.example.com", "nowhere.example.com")
            .await
            .is_empty()
    );
    assert!(core.account_providers().iter().any(|p| p.mail_servers));
}

/// A core with the test provider serving all it can, and an account that uses it all.
fn full_account() -> (Core<FakeServer>, AccountId) {
    let core = dav_core(FakeServer::default(), "0.1.0");
    let id = test_account(&core, "me");
    let mut account = core.account(&id).unwrap();
    account.contracts.push(Contract {
        name: "contacts.store".to_owned(),
        enabled: true,
    });
    core.cache().upsert_account(&account).unwrap();
    (core, id)
}

#[tokio::test]
async fn contacts_change_only_where_told_and_need_their_permission() {
    let (core, id) = full_account();
    let writer = addon(r#"["contacts:read", "contacts:write", "mail:read"]"#);
    let call = |method: &'static str, params| core.addon_call(&writer, method, params);
    let create = serde_json::json!({ "account": id.0, "book": "personal", "contact": {
        "given": "Ada", "surname": "Bloggs", "company": "Example",
        "emails": [{ "label": "work", "value": "ada@example.com" }, { "value": " " }]
    } });

    let created = call("contacts.create", create.clone()).await.unwrap();
    let change = serde_json::json!({ "account": id.0, "id": created["id"], "contact": {
        "company": "Other", "emails": [{ "id": "0", "label": "work", "value": "ada@example.com" }]
    } });
    call("contacts.update", change).await.unwrap();

    let none = serde_json::json!({});
    let books = call("contacts.books", none.clone()).await.unwrap();
    assert_eq!(books[0]["isDefault"], true);
    assert_eq!(books[1]["readOnly"], true);
    let contacts = call("contacts.contacts", none.clone()).await.unwrap();
    let ada = &contacts[0];
    assert_eq!(ada["name"], "Ada Bloggs", "not touched by the change");
    assert_eq!(ada["company"], "Other!");
    assert_eq!(ada["emails"][0]["label"], "work");
    assert_eq!((&ada["birthday"], &ada["more"]), (&"".into(), &true.into()));
    let found = serde_json::to_value(
        core.search("bloggs", false, &dockpost_model::TimeZone::UTC)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(found["contacts"][0]["id"], ada["id"]);

    let people = serde_json::json!({ "query": "ada" });
    let suggested = call("mail.people", people.clone()).await.unwrap();
    assert_eq!(suggested[0]["email"], "ada@example.com");
    let without = addon(r#"["mail:read"]"#);
    let suggested = core.addon_call(&without, "mail.people", people).await;
    assert_eq!(suggested.unwrap(), serde_json::json!([]));
    let refused = core.addon_call(&without, "contacts.contacts", none).await;
    assert!(matches!(refused, Err(Error::NotPermitted(_))));
    let reader = addon(r#"["contacts:read"]"#);
    let refused = core.addon_call(&reader, "contacts.create", create).await;
    assert!(matches!(refused, Err(Error::NotPermitted(_))));

    let gone = serde_json::json!({ "account": id.0, "id": ada["id"] });
    call("contacts.remove", gone).await.unwrap();
    assert!(core.cache().contacts(&id).unwrap().is_empty());
}

/// Lets the time of every snoozed email of the account come.
fn let_time_pass(core: &Core<FakeServer>, id: &AccountId) {
    let cache = core.cache();
    for mut snooze in cache.snoozes(id).unwrap() {
        snooze.until_ms = 1;
        cache.put_snooze(id, &snooze).unwrap();
    }
}

#[tokio::test]
async fn snoozed_mail_waits_in_its_folder_and_comes_back_unread_at_the_top() {
    let (core, id) = full_account();
    for email in ["first", "second"] {
        cached(&core, &id, email, Role::Inbox);
    }
    {
        // Older than the other, in a conversation of its own.
        let mut cache = core.cache();
        let mut first = cache.email(&id, "first").unwrap().unwrap();
        first.received_at = "2026-01-01T00:00:00Z".parse().unwrap();
        first.thread = "alone".to_owned();
        first.flags.seen = true;
        cache.upsert_emails(&[first]).unwrap();
    }
    let writer = addon(r#"["mail:read", "mail:write"]"#);
    let call = |method: &'static str, mut params: serde_json::Value| {
        params["account"] = id.0.clone().into();
        core.addon_call(&writer, method, params)
    };
    let listed = async |mailbox: &str| {
        let emails = call("mail.emails", serde_json::json!({ "mailbox": mailbox }));
        let emails = emails.await.unwrap();
        let ids = emails.as_array().unwrap().iter();
        ids.map(|e| {
            (
                e["id"].as_str().unwrap().to_owned(),
                e["snoozedUntil"].clone(),
            )
        })
        .collect::<Vec<_>>()
    };
    let until = "2100-01-01T08:00:00Z";
    let snooze = serde_json::json!({ "emails": ["first"], "until": until });

    let past = serde_json::json!({ "emails": ["first"], "until": "2026-01-01T08:00:00Z" });
    assert!(call("mail.snooze", past).await.is_err());
    call("mail.snooze", snooze.clone()).await.unwrap();

    assert_eq!(
        listed("id-Snoozed").await,
        [("first".to_owned(), until.into())]
    );
    let folders = call("mail.mailboxes", serde_json::json!({})).await.unwrap();
    let roles: Vec<_> = (folders.as_array().unwrap().iter())
        .map(|f| f["role"].as_str())
        .collect();
    assert!(roles.contains(&Some("snoozed")), "{roles:?}");
    assert!(core.wake_snoozed().await.unwrap().is_empty(), "not yet");

    let_time_pass(&core, &id);
    let woken = core.wake_snoozed().await.unwrap();
    assert_eq!(woken[0].1[0].remote_id, "first");
    assert_eq!(
        listed("inbox").await[0],
        ("first".to_owned(), serde_json::Value::Null)
    );
    assert!(
        !core
            .cache()
            .email(&id, "first")
            .unwrap()
            .unwrap()
            .flags
            .seen
    );
    assert!(core.wake_snoozed().await.unwrap().is_empty(), "only once");

    // Brought back by hand it stays as it was.
    call("mail.snooze", snooze.clone()).await.unwrap();
    let read = serde_json::json!({ "emails": ["first"], "seen": true });
    call("mail.mark", read).await.unwrap();
    call("mail.unsnooze", serde_json::json!({ "emails": ["first"] }))
        .await
        .unwrap();
    assert_eq!(listed("inbox").await[1].0, "first", "back at its date");
    assert!(
        core.cache()
            .email(&id, "first")
            .unwrap()
            .unwrap()
            .flags
            .seen
    );
}

#[tokio::test]
async fn a_snooze_ends_when_the_mail_is_moved_or_answered_and_survives_a_new_id() {
    let (core, id) = full_account();
    for email in ["moved", "renumbered", "waiting"] {
        cached(&core, &id, email, Role::Inbox);
    }
    {
        let mut cache = core.cache();
        for email in ["moved", "renumbered"] {
            let mut email = cache.email(&id, email).unwrap().unwrap();
            email.thread = email.remote_id.clone();
            cache.upsert_emails(&[email]).unwrap();
        }
    }
    let until = "2100-01-01T08:00:00Z".parse().unwrap();
    let all = ["moved", "renumbered", "waiting"].map(str::to_owned);
    core.snooze(&id, &all, until).await.unwrap();

    core.queue_moves(&id, vec!["moved".to_owned()], None, "inbox")
        .await
        .unwrap();
    {
        let mut cache = core.cache();
        let mut email = cache.email(&id, "renumbered").unwrap().unwrap();
        cache
            .remove_emails(&id, &["renumbered".to_owned()])
            .unwrap();
        email.remote_id = "new-id".to_owned();
        cache.upsert_emails(&[email]).unwrap();
        // Its conversation goes on.
        let mut answer = cache.email(&id, "waiting").unwrap().unwrap();
        answer.remote_id = "answer".to_owned();
        answer.mailboxes = vec!["inbox".to_owned()];
        answer.received_at = "2100-01-01T00:00:00Z".parse().unwrap();
        cache.upsert_emails(&[answer]).unwrap();
    }
    core.wake_answered(&id).await.unwrap();

    let cache = core.cache();
    let place = |email: &str| cache.email(&id, email).unwrap().unwrap().mailboxes;
    assert_eq!(place("waiting"), ["inbox"]);
    assert_eq!(place("new-id"), ["id-Snoozed"]);
    assert_eq!(cache.snoozed_until(&id, "new-id").unwrap(), Some(until));
    assert_eq!(cache.snoozed_until(&id, "moved").unwrap(), None);
}

#[tokio::test]
async fn many_emails_move_at_once_and_keep_their_other_folders() {
    let (core, id) = full_account();
    for email in ["one", "two"] {
        cached(&core, &id, email, Role::Inbox);
    }
    {
        let mut cache = core.cache();
        cache
            .upsert_mailboxes(&[
                folder(&id, "label", None, None),
                folder(&id, "done", None, None),
                folder(&id, "trash", None, Some(Role::Trash)),
            ])
            .unwrap();
        let mut two = cache.email(&id, "two").unwrap().unwrap();
        two.mailboxes.push("label".to_owned());
        cache.upsert_emails(&[two]).unwrap();
    }
    let place = |email: &str| core.cache().email(&id, email).unwrap().unwrap().mailboxes;
    let writer = addon(r#"["mail:write"]"#);
    let go = |from: &str, to: &str| {
        let params = serde_json::json!({ "account": id.0, "emails": ["one", "two"], "from": from, "to": to });
        core.addon_call(&writer, "mail.move", params)
    };

    go("inbox", "done").await.unwrap();
    assert_eq!(
        (place("one"), place("two")),
        (vec!["done".into()], vec!["done".into(), "label".into()])
    );
    go("done", "trash").await.unwrap();
    assert_eq!(place("two"), ["trash"], "the trash holds a message alone");
    assert!(go("trash", "nowhere").await.is_err());
}

#[tokio::test]
async fn newsletters_are_asked_for_once_per_new_message() {
    let (core, id) = full_account();
    for (email, from) in [
        ("old-1", "news@example.com"),
        ("list", "news@example.com"),
        ("old-2", "shop@example.com"),
        ("plain", "shop@example.com"),
    ] {
        cached(&core, &id, email, Role::Inbox);
        let mut cache = core.cache();
        let mut email = cache.email(&id, email).unwrap().unwrap();
        email.from = vec![dockpost_model::Address {
            name: None,
            email: from.to_owned(),
        }];
        if email.remote_id.starts_with("old") {
            email.received_at =
                Timestamp::from_millisecond(email.received_at.as_millisecond() - 86_400_000)
                    .unwrap();
        }
        cache.upsert_emails(&[email]).unwrap();
    }
    let reader = addon(r#"["mail:read"]"#);
    let ask = || core.addon_call(&reader, "mail.newsletters", serde_json::json!({}));

    let first = ask().await.unwrap();
    assert_eq!(
        first,
        serde_json::json!({ "newsletters": [], "complete": false })
    );
    let mut steps = 0;
    core.look_for_newsletters(&mut |_, found| {
        found.unwrap();
        steps += 1;
    })
    .await
    .unwrap();

    assert_eq!(steps, 1);
    let known = ask().await.unwrap();
    assert_eq!(known["complete"], true);
    assert_eq!(known["newsletters"].as_array().unwrap().len(), 1);
    assert_eq!(known["newsletters"][0]["address"], "news@example.com");
    assert_eq!(known["newsletters"][0]["email"], "list");
    assert_eq!(known["newsletters"][0]["count"], 2);
}

const DAV: [&str; 2] = ["caldav", "carddav"];

/// A core whose provider can use DAV servers too, in this version.
fn dav_core(server: FakeServer, version: &str) -> Core<FakeServer> {
    let core = core(server);
    install_dav(&core, version);
    core
}

fn install_dav(core: &Core<FakeServer>, version: &str) {
    let manifest = format!(
        "id = \"org.example.files\"\nversion = \"{version}\"\n\
         provides = [\"mail.store\", \"calendar.store\", \"contacts.store\"]\n\
         requires = [\"dockpost.provider ^1.11\"]\n\
         [contributes.account]\ndiscovery = [\"mail-servers\"]\nsign-in = [\"password\"]\n\
         [[contributes.account.servers]]\ndomains = [\"known.example\"]\n\
         imap = \"imaps://imap.known.example\"\nsmtp = \"smtp://out.known.example\"\n\
         caldav = \"https://dav.known.example/\"\ndav-domain = \"known.example\""
    );
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(&manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    core.install_provider(&package).unwrap();
}

#[tokio::test]
async fn finds_dav_servers_beside_mail_and_without_it() {
    let known =
        |service: &str, host: &str| format!("PROPFIND https://{host}/.well-known/{service}");
    let core = dav_core(
        FakeServer::default()
            .script("imap.example.com:993", IMAP_GREETS)
            .script("mail.example.com:587", MAIL_GREETS)
            .route(
                &known("caldav", "example.com"),
                301,
                Some("https://dav.example.net/cal/"),
                "",
            )
            .route("PROPFIND https://dav.example.net/cal/", 401, None, "")
            .route(&known("carddav", "imap.example.com"), 401, None, "")
            .route(&known("carddav", "cloud.example"), 301, Some("/dav/"), "")
            .route("PROPFIND https://cloud.example/dav/", 401, None, "")
            .route(
                &known("caldav", "plain.example"),
                301,
                Some("http://plain.example/dav/"),
                "",
            )
            .route("PROPFIND http://plain.example/dav/", 401, None, ""),
        "0.1.0",
    );
    let servers = |found: &[Service]| -> Vec<_> {
        let all = |s: &Service| (s.server.clone(), s.caldav.clone(), s.carddav.clone());
        found.iter().map(all).collect()
    };
    let text = |text: &str| Some(text.to_owned());

    let beside = core.discover("jane@example.com").await.unwrap();
    let listed = core.discover("jane@known.example").await.unwrap();
    let alone = core.discover("jane@cloud.example").await.unwrap();
    let typed = core
        .discover_servers("", "", "cloud.example")
        .await
        .unwrap();
    let unsafe_one = core.discover("jane@plain.example").await.unwrap();

    assert_eq!(
        servers(&beside),
        [(
            "imaps://imap.example.com".to_owned(),
            text("https://dav.example.net/cal/"),
            text("https://imap.example.com/.well-known/carddav"),
        )]
    );
    assert_eq!(servers(&listed)[0].1, text("https://dav.known.example/"));
    let dav = "https://cloud.example/dav/";
    assert_eq!(servers(&alone), [(dav.to_owned(), None, text(dav))]);
    assert_eq!(servers(&typed), servers(&alone));
    assert!(alone[0].smtp.is_none());
    assert!(unsafe_one.is_empty(), "no redirect away from HTTPS");
    assert!(core.http.requests().iter().all(|(_, auth)| auth.is_none()));
}

#[tokio::test]
async fn an_older_account_gets_its_dav_servers_once_after_the_update() {
    let dav = DAV.map(|service| format!("PROPFIND https://example.com/.well-known/{service}"));
    let server = FakeServer::default()
        .script("imap.example.com:993", IMAP)
        .script("smtp.example.com:465", SMTP)
        .route(&dav[0], 401, None, "")
        .route(&dav[0], 207, None, "")
        .route(&dav[1], 401, None, "");
    let (core, account) = mail_account_at(server, &SERVERS).await;
    let account = account.unwrap();
    assert!(
        !core.look_for_more(&account.id).await.unwrap(),
        "just asked"
    );

    install_dav(&core, "0.2.0");
    assert!(core.look_for_more(&account.id).await.unwrap());

    let now = core.account(&account.id).unwrap();
    let offered: Vec<_> = now.contracts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        offered,
        ["calendar.store", "mail.store"],
        "contacts were refused"
    );
    let Credentials::Basic { servers, .. } = secrets::load(&account.id).unwrap() else {
        panic!("a password");
    };
    assert_eq!(servers.len(), 4);
    let asked = core.http.requests().len();
    assert!(!core.look_for_more(&account.id).await.unwrap());
    assert_eq!(core.http.requests().len(), asked, "not again");
    let sent = core.http.requests();
    let with_password = sent.iter().filter(|(_, auth)| auth.is_some()).count();
    assert_eq!(with_password, 2, "once to each server found");
}

#[tokio::test]
async fn an_account_whose_provider_asks_for_more_needs_a_new_sign_in() {
    let (core, mut account) = graph_account(graph_server()).await;
    assert!(core.needs_sign_in_for(&account).is_empty());
    account.contracts.retain(|c| c.name != "tasks.store");
    assert_eq!(core.needs_sign_in_for(&account), ["tasks.store"]);
    let mail = mail_core(FakeServer::default());
    let id = test_account(&mail, "me");
    let account = mail.account(&id).unwrap();
    assert!(mail.needs_sign_in_for(&account).is_empty());
}

/// A core whose provider reads over HTTP and listens over IMAP, and an account that signed in there
/// with a browser. `imap` is the server's side of the sign-in.
async fn listening_account(host: &'static str, imap: Script) -> (Core<FakeServer>, Account) {
    let token = r#"{"access_token":"at-http","refresh_token":"rt-1","expires_in":3600}"#;
    let for_imap = r#"{"access_token":"at-imap","refresh_token":"rt-2","expires_in":3600}"#;
    let server = FakeServer::default()
        .route("POST https://id.example.com/token", 200, None, token)
        .route("POST https://id.example.com/token", 200, None, for_imap)
        .route(
            &format!("PROPFIND https://{host}/"),
            200,
            None,
            "jane@example.com",
        )
        .script("imap.example.com:993", imap);
    let core = core(server);
    let manifest = "id = \"org.example.both\"\nversion = \"0.1.0\"\n\
                    provides = [\"mail.store\"]\nrequires = [\"dockpost.provider ^1.12\"]\n\
                    network = [\"imap.example.com\"]\n\
                    [contributes.account]\nsign-in = [\"browser\"]\n\
                    [contributes.account.oauth]\nclient-id = \"dockpost\"\nscopes = [\"read\", \"send\"]\n\
                    authorization-endpoint = \"https://id.example.com/authorize\"\n\
                    token-endpoint = \"https://id.example.com/token\"\n\
                    [contributes.account.oauth.connections.imap]\n\
                    server = \"imaps://imap.example.com\"\nscopes = [\"listen\"]";
    let package = dockpost_addon::Package {
        manifest: dockpost_addon::Manifest::parse(manifest).unwrap(),
        files: [(dockpost_addon::COMPONENT.to_owned(), TEST_PROVIDER.to_vec())].into(),
        signed: false,
    };
    core.install_provider(&package).unwrap();
    let browser = browser_for("c0de", "dockpost", "read send listen");
    let oauth = OAuthProvider::default();
    let mut account = core
        .add_account_with_oauth("org.example.both", host, &oauth, browser)
        .await
        .unwrap();
    // The test provider's sign-in offers something else over HTTP.
    account.contracts = vec![Contract {
        name: "mail.store".to_owned(),
        enabled: true,
    }];
    core.cache().upsert_account(&account).unwrap();
    (core, account)
}

#[tokio::test]
async fn listens_at_a_second_server_with_a_token_of_its_own() {
    const SAYS: Script = &[
        ("TLS imap.example.com", "* OK hello\r\n"),
        ("d3 AUTHENTICATE XOAUTH2", "+ \r\n"),
        // user=jane@example.com, auth=Bearer at-imap
        (
            "dXNlcj1qYW5lQGV4YW1wbGUuY29tAWF1dGg9QmVhcmVyIGF0LWltYXABAQ==",
            "* CAPABILITY IMAP4rev1 IDLE\r\nd3 OK in\r\n",
        ),
        ("IDLE", "* 5 EXISTS\r\n"),
        ("never", ""),
    ];
    let (core, account) = listening_account("both.example.com", SAYS).await;
    assert!(!core.hears_after_sign_in(&account));
    let (mut synced, mut connected) = (0, false);
    let mut on_synced = |part: Synced| synced += usize::from(part == Synced::Mail);

    let watching = core.watch_once(&account.id, &mut on_synced, &mut connected);
    let ended = tokio::time::timeout(std::time::Duration::from_secs(2), watching).await;

    assert!(ended.is_err(), "it goes on waiting");
    assert!(connected);
    assert_eq!(synced, 3, "at the start, once it listens, and for the news");
    let bodies = core.http.bodies.lock().unwrap().clone();
    let asked: Vec<_> = bodies.iter().filter(|b| b.contains("grant_type")).collect();
    assert!(asked[0].ends_with("&scope=read+send"), "{}", asked[0]);
    assert!(asked[1].contains("refresh_token=rt-1&"), "{}", asked[1]);
    assert!(asked[1].ends_with("&scope=listen"), "{}", asked[1]);
    let Credentials::OAuth {
        access_token,
        refresh_token,
        ..
    } = secrets::load(&account.id).unwrap()
    else {
        panic!("expected OAuth credentials");
    };
    assert_eq!(
        access_token.expose(),
        "at-http",
        "the other token is not kept"
    );
    assert_eq!(refresh_token.unwrap().expose(), "rt-2");
}

#[tokio::test]
async fn looks_every_minute_where_the_second_server_refuses() {
    const REFUSES: Script = &[
        ("TLS imap.example.com", "* OK hello\r\n"),
        ("d3 AUTHENTICATE XOAUTH2", "+ \r\n"),
        (
            "dXNlcj1qYW5lQGV4YW1wbGUuY29tAWF1dGg9QmVhcmVyIGF0LWltYXABAQ==",
            "+ eyJzdGF0dXMiOiI0MDAifQ==\r\n",
        ),
        ("", "d3 NO AUTHENTICATE failed.\r\n"),
        ("never", ""),
    ];
    let (core, account) = listening_account("refuses.example.com", REFUSES).await;
    // An account from before the provider could listen has not agreed to it.
    let (older, earlier) = listening_account("older.example.com", REFUSES).await;
    let mut before = secrets::load(&earlier.id).unwrap();
    let Credentials::OAuth { connections, .. } = &mut before else {
        panic!("expected OAuth credentials");
    };
    connections.clear();
    secrets::store(&earlier.id, &before).unwrap();
    assert!(older.hears_after_sign_in(&earlier));

    tokio::time::pause();
    for (core, account, tokens) in [(&core, &account, 2), (&older, &earlier, 1)] {
        let mut connected = false;
        let started = tokio::time::Instant::now();
        core.watch_once(&account.id, &mut |_| {}, &mut connected)
            .await
            .expect("nobody sees an error");

        assert!(!connected);
        assert_eq!(started.elapsed().as_secs() / 60, 5);
        let requests = core.http.requests();
        let asked = requests.iter().filter(|(r, _)| r.ends_with("/token"));
        assert_eq!(asked.count(), tokens);
    }
}

#[tokio::test]
async fn an_outlook_account_hears_of_mail_over_imap_and_reads_it_over_graph() {
    const SAYS: Script = &[
        ("TLS outlook.office365.com", "* OK hello\r\n"),
        ("d3 AUTHENTICATE XOAUTH2", "+ \r\n"),
        // user=jane@example.com, auth=Bearer at-imap
        (
            "dXNlcj1qYW5lQGV4YW1wbGUuY29tAWF1dGg9QmVhcmVyIGF0LWltYXABAQ==",
            "d3 OK AUTHENTICATE completed.\r\n",
        ),
        ("s EXAMINE INBOX", "* 4 EXISTS\r\ns OK [READ-ONLY] done\r\n"),
        ("i IDLE", "+ IDLE accepted\r\n* 5 EXISTS\r\n"),
        ("never", ""),
    ];
    let token = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
    let server = graph_server()
        .route(
            &format!("POST {token}"),
            200,
            None,
            r#"{"access_token":"at-imap","expires_in":3600}"#,
        )
        .script("outlook.office365.com:993", SAYS);
    let (core, mut account) = graph_account(server).await;
    // The keychain is shared: an account of its own.
    core.remove_account(&account.id).await.unwrap();
    account.id = AccountId("dockpost.graph:listens".to_owned());
    account.contracts.retain(|c| c.name == "mail.store");
    core.cache().upsert_account(&account).unwrap();
    let outlook = addons::Provider::<FakeServer>::graph().unwrap();
    let oauth = outlook.account.unwrap().oauth.unwrap();
    let imap = &oauth.connections["imap"];
    let credentials = Credentials::OAuth {
        client_id: oauth.client_id,
        token_endpoint: token.to_owned(),
        revocation_endpoint: None,
        access_token: Secret::new("at-graph"),
        refresh_token: Some(Secret::new("rt")),
        expires_at: None,
        scope: Some(oauth.scopes.join(" ")),
        connections: vec![Reach {
            service: "imap".to_owned(),
            server: Url::parse(&imap.server).unwrap(),
            scope: imap.scopes.join(" "),
        }],
        address: "jane@example.com".to_owned(),
    };
    secrets::store(&account.id, &credentials).unwrap();
    let (mut synced, mut connected) = (Vec::new(), false);
    let started = std::time::Instant::now();
    let mut on_synced = |part: Synced| {
        if part == Synced::Mail {
            synced.push(started.elapsed().as_secs());
        }
    };

    let watching = core.watch_once(&account.id, &mut on_synced, &mut connected);
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), watching).await;

    assert!(ended.is_err(), "it goes on waiting");
    assert!(connected);
    assert_eq!(
        synced.len(),
        4,
        "at the start, listening, news, once more: {synced:?}"
    );
    assert!(synced[3] >= synced[2] + 3);
    let http = core.http.requests();
    let graph = http
        .iter()
        .filter(|(r, _)| r.contains("graph.microsoft.com"));
    assert!(
        graph
            .skip(1)
            .all(|(_, auth)| auth.as_deref() != Some("Bearer at-imap"))
    );
}

const MEETINGS: &str = "https://calendar.example.com/";

/// A file as Exchange writes it: with its own name for the zone, and an alarm.
fn meeting(method: &str, event: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\nMETHOD:{method}\nVERSION:2.0\nBEGIN:VTIMEZONE\nTZID:W. Europe Standard Time\n\
         BEGIN:STANDARD\nDTSTART:16010101T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\n\
         RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\nEND:STANDARD\n\
         BEGIN:DAYLIGHT\nDTSTART:16010101T020000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\n\
         RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3\nEND:DAYLIGHT\nEND:VTIMEZONE\n\
         BEGIN:VEVENT\nUID:plan\nORGANIZER;CN=Sam:mailto:Sam@example.org\n\
         ATTENDEE;CN=\"Jane: me\";PARTSTAT=NEEDS-ACTION;RSVP=TRUE:MAILTO:Jane@example.com\n\
         ATTENDEE;PARTSTAT=ACCEPTED:mailto:bob@example.org\n{event}\n\
         BEGIN:VALARM\nTRIGGER:-PT5M\nEND:VALARM\nEND:VEVENT\nEND:VCALENDAR\n"
    )
}

const SERIES: &str = "SUMMARY:Planning\\, part 1\nLOCATION:Room 1\nSEQUENCE:1\n\
    DTSTAMP:20260101T000000Z\nRRULE:FREQ=WEEKLY;UNTIL=20260801T080000Z\n\
    DTSTART;TZID=W. Europe Standard Time:20260701T100000\n\
    DTEND;TZID=W. Europe Standard Time:20260701T110000";

/// What the meeting looks like in an email, and what comes of an answer.
struct Guest {
    core: Core<FakeServer>,
    account: Account,
}

impl Guest {
    async fn new() -> Self {
        let (core, account) = calendar_account().await;
        core.http.answer(&format!("POST {MEETINGS}answers"), &[""]);
        core.sync_calendars(&account).await.unwrap();
        Self { core, account }
    }

    async fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Error> {
        let view = addon(r#"["mail:read", "mail:send"]"#);
        self.core.addon_call(&view, method, params).await
    }

    async fn show(&self, email: &str, data: &str) -> serde_json::Value {
        let url = format!("GET {MEETINGS}invitations/{email}");
        self.core.http.answer(&url, &[data]);
        let params = serde_json::json!({ "account": self.account.id.0, "email": email });
        self.call("mail.invitation", params).await.unwrap()
    }

    async fn answer(&self, email: &str, answer: &str) -> Result<serde_json::Value, Error> {
        let params =
            serde_json::json!({ "account": self.account.id.0, "email": email, "answer": answer });
        self.call("mail.answerInvitation", params).await
    }

    fn mails(&self) -> Vec<String> {
        let bodies = self.core.http.bodies.lock().unwrap().clone();
        bodies.into_iter().filter(|b| b.contains(" > ")).collect()
    }

    async fn held(&self) -> Option<String> {
        let provider = self.core.provider(&self.account.provider).unwrap();
        let http = self.core.http.clone();
        let mut calendar = provider.start_calendar(http, &self.account).await.unwrap();
        calendar.object("plan").await.unwrap()
    }
}

#[tokio::test]
async fn an_invitation_is_shown_and_answered_once_per_answer() {
    let jane = Guest::new().await;
    let asked = meeting("REQUEST", SERIES);

    let shown = jane.show("m1", &asked).await;
    assert_eq!(
        shown,
        serde_json::json!({
            "kind": "request", "state": "new", "title": "Planning, part 1", "location": "Room 1",
            "organizer": { "name": "Sam", "email": "sam@example.org" },
            "allDay": false, "start": "2026-07-01T08:00:00Z", "end": "2026-07-01T09:00:00Z",
            "recurrence": { "frequency": "weekly", "interval": 1, "count": null, "until": "2026-08-01" },
            "answer": null, "actions": ["accepted", "tentative", "declined"],
            "inCalendar": false, "busy": shown["busy"],
        })
    );
    assert!(jane.mails().is_empty() && jane.held().await.is_none());

    for _ in 0..2 {
        let done = jane.answer("m1", "accepted").await.unwrap();
        assert!(done["calendarError"].is_null());
    }
    let mails = jane.mails();
    assert_eq!(mails.len(), 1);
    assert!(
        mails[0].contains("\njane@example.com > sam@example.org\nAccepted: Planning, part 1\n")
    );
    assert!(mails[0].contains("METHOD:REPLY") && mails[0].contains("BEGIN:VTIMEZONE"));
    assert!(
        mails[0].contains("ATTENDEE;CN=\"Jane: me\";PARTSTAT=ACCEPTED:MAILTO:Jane@example.com")
    );
    assert!(
        !mails[0].contains("bob@")
            && !mails[0].contains("VALARM")
            && !mails[0].contains("LOCATION")
    );
    let held = jane.held().await.unwrap();
    assert!(held.contains("ORGANIZER;CN=Sam;SCHEDULE-AGENT=CLIENT:"));
    assert!(held.contains("bob@") && held.contains("PARTSTAT=ACCEPTED:MAILTO:Jane"));
    assert!(!held.contains("METHOD") && !held.contains("VALARM"));
    let shown = jane.show("m1", &asked).await;
    assert_eq!(
        (&shown["answer"], &shown["inCalendar"]),
        (&"accepted".into(), &true.into())
    );

    jane.answer("m1", "declined").await.unwrap();
    jane.answer("m1", "accepted").await.unwrap();
    let ids: std::collections::HashSet<String> = (jane.mails().iter())
        .map(|m| m.lines().nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 3);
    jane.answer("m1", "declined").await.unwrap();
    assert!(jane.held().await.is_none());
    assert!(jane.answer("m1", "removed").await.is_err());
}

#[tokio::test]
async fn a_meeting_that_changes_or_is_cancelled_takes_the_calendar_along() {
    let jane = Guest::new().await;
    let zone = "TZID=W. Europe Standard Time";
    jane.show("m1", &meeting("REQUEST", SERIES)).await;
    jane.answer("m1", "accepted").await.unwrap();

    // One occurrence moves, another is cancelled, written in another zone.
    let moved = format!(
        "SUMMARY:Planning\nSEQUENCE:1\nDTSTAMP:20260102T000000Z\nRECURRENCE-ID;{zone}:20260708T100000\n\
         DTSTART;{zone}:20260708T150000\nDTEND;{zone}:20260708T160000"
    );
    let shown = jane.show("m2", &meeting("REQUEST", &moved)).await;
    assert_eq!(shown["start"], "2026-07-08T13:00:00Z");
    jane.answer("m2", "tentative").await.unwrap();
    let off = "SUMMARY:Planning\nSEQUENCE:2\nDTSTAMP:20260103T000000Z\n\
               RECURRENCE-ID:20260715T080000Z\nDTSTART:20260715T080000Z";
    let shown = jane.show("m3", &meeting("CANCEL", off)).await;
    assert_eq!(
        (&shown["kind"], &shown["actions"]),
        (&"cancelled".into(), &serde_json::json!(["removed"]))
    );
    let mails = jane.mails().len();
    jane.answer("m3", "removed").await.unwrap();
    assert_eq!(jane.mails().len(), mails);
    let held = jane.held().await.unwrap();
    assert_eq!(held.matches("BEGIN:VEVENT").count(), 2);
    assert_eq!(held.matches("BEGIN:VTIMEZONE").count(), 1);
    assert!(held.contains("PARTSTAT=TENTATIVE:MAILTO:Jane"));
    assert!(held.contains("EXDATE;TZID=\"W. Europe Standard Time\":20260715T100000"));
    let shown = jane.show("m3", &meeting("CANCEL", off)).await;
    assert_eq!(shown["actions"], serde_json::json!([]));

    // The whole series moves: the changes to single occurrences are over.
    let later = SERIES
        .replace("SEQUENCE:1", "SEQUENCE:3")
        .replace("T100000", "T093000");
    let shown = jane.show("m4", &meeting("REQUEST", &later)).await;
    assert_eq!(
        (&shown["state"], &shown["answer"]),
        (&"changed".into(), &"accepted".into())
    );
    jane.answer("m4", "accepted").await.unwrap();
    let held = jane.held().await.unwrap();
    assert_eq!(held.matches("BEGIN:VEVENT").count(), 1);
    assert!(held.contains("20260701T093000") && !held.contains("EXDATE"));
    let old = jane.show("m1", &meeting("REQUEST", SERIES)).await;
    assert_eq!(
        (&old["state"], &old["actions"]),
        (&"outdated".into(), &serde_json::json!([]))
    );
    assert!(jane.answer("m1", "accepted").await.is_err());

    let over = SERIES.replace("SEQUENCE:1", "SEQUENCE:4");
    for method in ["REQUEST", "CANCEL"] {
        let forged = meeting(method, &over).replace("Sam@example.org", "eve@example.net");
        let shown = jane.show("m6", &forged).await;
        assert_eq!(shown["actions"], serde_json::json!([]), "{method}");
    }
    let real = jane.show("m4", &meeting("REQUEST", &later)).await;
    assert_ne!(real["state"], "outdated");
    jane.show("m5", &meeting("CANCEL", &over)).await;
    jane.answer("m5", "removed").await.unwrap();
    assert!(jane.held().await.is_none());
}

#[tokio::test]
async fn only_guests_answer_and_a_failing_calendar_is_told() {
    let jane = Guest::new().await;
    let asked = meeting("REQUEST", SERIES);
    let strangers = asked.replace("Jane@example.com", "someone@example.com");
    let shown = jane.show("m1", &strangers).await;
    assert_eq!(
        (&shown["kind"], &shown["actions"]),
        (&"event".into(), &serde_json::json!(["added"]))
    );
    jane.answer("m1", "added").await.unwrap();
    assert!(jane.answer("m1", "accepted").await.is_err());
    assert!(jane.mails().is_empty() && jane.held().await.is_some());

    let alias = asked
        .replace("Jane@example.com", "alias@example.com")
        .replace("UID:plan", "UID:refused");
    jane.show("m2", &alias).await;
    for _ in 0..2 {
        let done = jane.answer("m2", "accepted").await.unwrap();
        assert!(done["calendarError"].as_str().unwrap().contains("refused"));
    }
    assert_eq!(jane.mails().len(), 1);
    assert!(jane.mails()[0].contains("\nalias@example.com > "));

    // The server of this one does everything, also for guests it knows by another address.
    let served = strangers.replace("UID:plan", "UID:served");
    let shown = jane.show("served", &served).await;
    assert_eq!(
        (&shown["state"], &shown["inCalendar"]),
        (&"changed".into(), &serde_json::Value::Null)
    );
    jane.answer("served", "declined").await.unwrap();
    assert!(jane.mails()[1].starts_with("served Answer::Declined"));

    for nothing in [
        "",
        "BEGIN:VCALENDAR",
        &meeting("REPLY", SERIES),
        &"BEGIN:VEVENT\n".repeat(9999),
    ] {
        assert!(jane.show("m3", nothing).await.is_null());
    }
    let reader = addon(r#"["mail:read"]"#);
    let refused = jane
        .core
        .addon_call(&reader, "mail.answerInvitation", serde_json::json!({}));
    assert!(matches!(refused.await, Err(Error::NotPermitted(_))));
}

/// Jane's calendar, where she plans a lunch with Sam.
struct Host {
    core: Core<FakeServer>,
    account: Account,
}

impl Host {
    async fn new(server: &str) -> Self {
        let (core, mut account) = calendar_account().await;
        account.remote_id = server.to_owned();
        account.contracts.push(Contract {
            name: "mail.store".to_owned(),
            enabled: true,
        });
        core.cache().upsert_account(&account).unwrap();
        core.http.answer(&format!("POST {MEETINGS}meetings"), &[""]);
        core.sync_calendars(&account).await.unwrap();
        Self { core, account }
    }

    async fn plan(
        &self,
        method: &str,
        id: Option<&str>,
        title: &str,
        guests: Option<&[&str]>,
    ) -> Result<serde_json::Value, Error> {
        let start = Timestamp::now().as_millisecond() + 86_400_000;
        let at = |ms: i64| Timestamp::from_millisecond(start + ms).unwrap().to_string();
        let mut event = serde_json::json!({ "calendar": "personal", "title": title,
            "start": at(0), "end": at(3_600_000) });
        if let Some(guests) = guests {
            let people = guests.iter().map(|g| serde_json::json!({ "email": g }));
            event["guests"] = people.collect();
        }
        let mut params = serde_json::json!({ "account": self.account.id.0, "event": event });
        if let Some(id) = id {
            params["id"] = id.into();
        }
        let view = addon(r#"["calendar:read", "calendar:write", "calendar:invite"]"#);
        self.core.addon_call(&view, method, params).await
    }

    async fn event(&self) -> serde_json::Value {
        let now = Timestamp::now().as_millisecond();
        let at = |ms: i64| Timestamp::from_millisecond(now + ms).unwrap().to_string();
        let range = serde_json::json!({ "from": at(0), "to": at(3 * 86_400_000) });
        let view = addon(r#"["calendar:read"]"#);
        let events = self.core.addon_call(&view, "calendar.events", range).await;
        events.unwrap()[0].clone()
    }

    /// The subjects of the mails to guests, and who got them.
    fn mails(&self) -> Vec<String> {
        let bodies = self.core.http.bodies.lock().unwrap().clone();
        let mails = bodies.iter().filter(|b| b.contains("METHOD:"));
        mails
            .map(|m| m.lines().next().unwrap().to_owned())
            .collect()
    }
}

#[tokio::test]
async fn guests_are_told_by_mail_where_the_server_tells_nobody() {
    let jane = Host::new("calendar").await;
    let guests: &[&str] = &["Sam@example.org", "sam@example.org", "jane@example.com"];
    let created = jane
        .plan("calendar.create", None, "Lunch", Some(guests))
        .await;
    let id = created.unwrap()["id"].as_str().unwrap().to_owned();
    let mut expected = vec!["Invitation: Lunch > sam@example.org"];
    assert_eq!(jane.mails(), expected);
    let event = jane.event().await;
    assert_eq!(event["isOrganizer"], true);
    assert_eq!(event["organizer"]["email"], "jane@example.com");
    let sam = serde_json::json!([{ "name": null, "email": "Sam@example.org", "response": "none" }]);
    assert_eq!(event["guests"], sam);

    // Nothing that a guest sees changed.
    let again = jane.plan("calendar.update", Some(&id), "Lunch", None).await;
    again.unwrap();
    assert_eq!(jane.mails(), expected);

    let both: &[&str] = &["sam@example.org", "alex@example.org"];
    let more = jane
        .plan("calendar.update", Some(&id), "Lunch", Some(both))
        .await;
    more.unwrap();
    expected.push("Invitation: Lunch > alex@example.org");
    let renamed = jane
        .plan("calendar.update", Some(&id), "Dinner", None)
        .await;
    renamed.unwrap();
    expected.push("Changed: Dinner > sam@example.org,alex@example.org");
    assert_eq!(jane.mails(), expected);

    let params = serde_json::json!({ "account": jane.account.id.0, "id": id });
    let view = addon(r#"["calendar:write"]"#);
    let removed = jane.core.addon_call(&view, "calendar.remove", params).await;
    removed.unwrap();
    expected.push("Cancelled: Dinner > sam@example.org,alex@example.org");
    assert_eq!(jane.mails(), expected);
}

#[tokio::test]
async fn a_server_that_invites_is_left_to_it() {
    let jane = Host::new("invites").await;
    let sam: &[&str] = &["sam@example.org"];
    let created = jane.plan("calendar.create", None, "Lunch", Some(sam)).await;
    let id = created.unwrap()["id"].as_str().unwrap().to_owned();
    jane.plan("calendar.update", Some(&id), "Dinner", None)
        .await
        .unwrap();
    assert_eq!(jane.event().await["guests"][0]["email"], "sam@example.org");
    assert!(jane.mails().is_empty());
}

#[tokio::test]
async fn inviting_takes_a_permission_and_real_addresses() {
    let jane = Host::new("calendar").await;
    let bad: &[&str] = &["sam@example.org\r\nBcc: eve@example.org"];
    let refused = jane.plan("calendar.create", None, "Lunch", Some(bad)).await;
    assert!(matches!(refused, Err(Error::InvalidParams(_))));

    let now = Timestamp::now().to_string();
    let event = serde_json::json!({ "calendar": "personal", "title": "Lunch", "start": now,
        "end": now, "guests": [{ "email": "sam@example.org" }] });
    let params = serde_json::json!({ "account": jane.account.id.0, "event": event });
    let view = addon(r#"["calendar:read", "calendar:write"]"#);
    let refused = jane.core.addon_call(&view, "calendar.create", params).await;
    assert!(matches!(refused, Err(Error::NotPermitted(_))));
    assert!(jane.mails().is_empty());

    // An older provider has none, and says so.
    let (core, _) = calendar_account_at(true).await;
    let calendars = core.addon_call(&view, "calendar.calendars", serde_json::json!(null));
    assert!(
        calendars
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["guests"] == false)
    );
}

#[tokio::test]
async fn a_guests_answer_goes_onto_the_event_when_its_message_is_opened() {
    let jane = Host::new("calendar").await;
    let sam: &[&str] = &["sam@example.org"];
    let created = jane.plan("calendar.create", None, "Lunch", Some(sam)).await;
    let id = created.unwrap()["id"].as_str().unwrap().to_owned();
    let reply = format!(
        "BEGIN:VCALENDAR\nMETHOD:REPLY\nBEGIN:VEVENT\nUID:{id}\nDTSTAMP:20270102T100000Z\n\
         ATTENDEE;CN=Sam;PARTSTAT=ACCEPTED:mailto:sam@example.org\nEND:VEVENT\nEND:VCALENDAR\n"
    );
    let url = format!("GET {MEETINGS}invitations/r1");
    jane.core.http.answer(&url, &[&reply]);
    let open = async |answers: bool| {
        let params = serde_json::json!({ "account": jane.account.id.0, "email": "r1",
            "answers": answers });
        let view = addon(r#"["mail:read"]"#);
        let shown = jane.core.addon_call(&view, "mail.invitation", params).await;
        shown.unwrap()
    };

    // Without the message in the cache nobody knows who sent it.
    let shown = open(true).await;
    assert_eq!(
        (&shown["kind"], &shown["state"]),
        (&"answer".into(), &"doubtful".into())
    );
    let email = Email {
        account: jane.account.id.clone(),
        remote_id: "r1".to_owned(),
        thread: "t".to_owned(),
        mailboxes: Vec::new(),
        flags: Default::default(),
        from: vec![dockpost_model::Address {
            name: None,
            email: "Sam@example.org".to_owned(),
        }],
        to: Vec::new(),
        subject: "Accepted: Lunch".to_owned(),
        received_at: Timestamp::now(),
        preview: String::new(),
        size: 1,
        has_attachment: false,
    };
    jane.core.cache().upsert_emails(&[email]).unwrap();
    assert!(open(false).await.is_null(), "older views know no answers");
    assert_eq!(jane.event().await["guests"][0]["response"], "none");

    let shown = open(true).await;
    assert_eq!(shown["state"], "noted");
    assert_eq!(
        shown["guest"],
        serde_json::json!({ "name": "Sam", "email": "sam@example.org" })
    );
    assert_eq!(
        (&shown["answer"], &shown["title"]),
        (&"accepted".into(), &"Lunch".into())
    );
    assert_eq!(jane.event().await["guests"][0]["response"], "accepted");
    assert_eq!(jane.mails().len(), 1, "an answer tells nobody");
}
