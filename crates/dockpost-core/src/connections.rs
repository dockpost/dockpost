//! Signed-in connections to mail servers that speak IMAP and SMTP
//! ([ADR 21](../../../docs/decisions/0021-imap-providers-speak-over-connections-the-core-signs-in.md)).
//! The core speaks just enough of both to encrypt and sign in; the provider does the rest.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dockpost_model::AccountId;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::time::timeout;
use url::Url;

use crate::addons::connections::Error as Refusal;
use crate::http::{HttpError, Transport};
use crate::{Credentials, Error, on_loopback, token_for};

/// From connecting to being signed in.
const SIGN_IN_TIME: Duration = Duration::from_secs(60);
/// How long a server that is only looked for may take to greet.
const PROBE_TIME: Duration = Duration::from_secs(5);
/// How long a write may make no progress.
const STALLED: Duration = Duration::from_secs(60);
/// What a server may say before the sign-in is done.
const MAX_CHATTER: usize = 256 << 10;
const CHUNK: usize = 64 << 10;

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<S: AsyncRead + AsyncWrite + Send + Unpin> Stream for S {}

pub type Socket = Box<dyn Stream>;

/// A connection a provider speaks over.
pub struct Connection {
    socket: Socket,
    /// Read from the socket, but not yet handed on.
    unread: Vec<u8>,
    /// Bytes read during the sign-in.
    chatter: usize,
}

impl Connection {
    fn new(socket: Socket) -> Self {
        Self {
            socket,
            unread: Vec::new(),
            chatter: 0,
        }
    }

    /// What has arrived, or arrives within `wait`; empty once the server has closed.
    pub(crate) async fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, String> {
        if !self.unread.is_empty() {
            return Ok(Some(std::mem::take(&mut self.unread)));
        }
        let mut chunk = vec![0; CHUNK];
        match timeout(wait, self.socket.read(&mut chunk)).await {
            Err(_) => Ok(None),
            Ok(Err(e)) => Err(e.to_string()),
            Ok(Ok(read)) => {
                chunk.truncate(read);
                Ok(Some(chunk))
            }
        }
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        let stalled = |_| "the server takes no more data".to_owned();
        for chunk in bytes.chunks(CHUNK) {
            let write = timeout(STALLED, self.socket.write_all(chunk)).await;
            write.map_err(stalled)?.map_err(|e| e.to_string())?;
        }
        let flush = timeout(STALLED, self.socket.flush()).await;
        flush.map_err(stalled)?.map_err(|e| e.to_string())
    }

    /// The server's next line during the sign-in, without its end.
    async fn line(&mut self) -> Result<String, Refusal> {
        loop {
            if let Some(end) = self.unread.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.unread.drain(..=end).collect();
                return Ok(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
            let mut chunk = vec![0; 4096];
            let read = self.socket.read(&mut chunk).await;
            let read = read.map_err(|e| Refusal::Failed(e.to_string()))?;
            self.chatter += read;
            if read == 0 {
                return Err(failed("the server closed the connection"));
            }
            if self.chatter > MAX_CHATTER {
                return Err(failed("the server says too much before the sign-in"));
            }
            self.unread.extend_from_slice(&chunk[..read]);
        }
    }

    async fn say(&mut self, line: &str) -> Result<(), Refusal> {
        let line = format!("{line}\r\n");
        self.write(line.as_bytes()).await.map_err(Refusal::Failed)
    }

    /// Continues over TLS. What came before it was not protected, so nothing of it stays.
    async fn encrypt<T: Transport>(self, http: &T, host: &str) -> Result<Self, Refusal> {
        let socket = http.secure(self.socket, host).await.map_err(lost)?;
        Ok(Self::new(socket))
    }
}

fn failed(reason: &str) -> Refusal {
    Refusal::Failed(reason.to_owned())
}

/// Why there is no token.
fn refused(error: Error) -> Refusal {
    match error {
        Error::Unauthorized => Refusal::Unauthorized,
        other => Refusal::Failed(other.to_string()),
    }
}

fn lost(error: HttpError) -> Refusal {
    Refusal::Failed(error.0)
}

/// Checks the address of the server for `service`. `imaps` and `smtps` encrypt from the start;
/// `imap` and `smtp` have to switch to TLS before the sign-in (STARTTLS), except on loopback.
pub(crate) fn url(service: &str, server: &str) -> Result<Url, Error> {
    let server = server.trim().to_ascii_lowercase();
    let invalid = || Error::InvalidServer(server.clone());
    let url = Url::parse(&server).map_err(|_| invalid())?;
    let known = matches!(
        (service, url.scheme()),
        ("imap", "imap" | "imaps") | ("smtp", "smtp" | "smtps")
    );
    let bare = matches!(url.path(), "" | "/") && url.query().is_none() && url.fragment().is_none();
    if !known
        || !bare
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

fn default_port(scheme: &str) -> u16 {
    match scheme {
        "imaps" => 993,
        "imap" => 143,
        "smtps" => 465,
        _ => 587,
    }
}

/// Connects to the account's server for `service` and signs in.
pub(crate) async fn connect<T: Transport>(
    http: &T,
    service: &str,
    account: &AccountId,
    credentials: &Credentials,
) -> Result<Connection, Refusal> {
    let none = || Refusal::NotPermitted(format!("this account has no server for {service}"));
    let token;
    let (url, login, by_token) = match credentials {
        Credentials::Basic {
            username,
            password,
            servers,
            ..
        } => {
            let found = servers.iter().find(|(name, _)| name == service);
            let (_, url) = found.ok_or_else(none)?;
            (url, (username.as_str(), password.expose()), false)
        }
        Credentials::OAuth { address, .. } => {
            let asked = token_for(http, account, service).await;
            token = asked.map_err(refused)?.ok_or_else(none)?;
            (&token.0, (address.as_str(), token.1.expose()), true)
        }
    };
    let signing_in = async {
        let connection = greet(http, service, url).await?;
        match service {
            "imap" if by_token => imap_with_token(connection, login).await,
            "imap" => imap(connection, login).await,
            _ => smtp(connection, login).await,
        }
    };
    let silent = |_| {
        let host = url.host_str().unwrap_or_default();
        Refusal::Failed(format!("{host} does not answer"))
    };
    timeout(SIGN_IN_TIME, signing_in).await.map_err(silent)?
}

/// Whether a server for `service` answers at `url`, with encryption and a valid certificate.
/// Ends before the sign-in.
pub(crate) async fn answers<T: Transport>(http: &T, service: &str, url: &Url) -> bool {
    // On the heap: several run at once inside one future, which would outgrow the stack.
    let greeting = timeout(PROBE_TIME, Box::pin(greet(http, service, url))).await;
    matches!(greeting, Ok(Ok(_)))
}

/// Connects, hears the greeting and has the connection encrypted.
async fn greet<T: Transport>(http: &T, service: &str, url: &Url) -> Result<Connection, Refusal> {
    let host = url.host_str().unwrap_or_default();
    let port = url.port().unwrap_or_else(|| default_port(url.scheme()));
    let encrypted = url.scheme().ends_with('s');
    let socket = http.connect(host, port).await.map_err(lost)?;
    let mut connection = Connection::new(socket);
    if encrypted {
        connection = connection.encrypt(http, host).await?;
    }
    let upgrade = (!encrypted && !on_loopback(url)).then_some(host);
    match service {
        "imap" => imap_greeting(http, connection, upgrade).await,
        _ => smtp_greeting(http, connection, upgrade).await,
    }
}

/// SASL PLAIN (RFC 4616).
fn plain((username, password): (&str, &str)) -> String {
    STANDARD.encode(format!("\0{username}\0{password}"))
}

/// Has a word of its own in `text`, whatever its case.
fn has(text: &str, word: &str) -> bool {
    text.split_ascii_whitespace()
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// With `upgrade`, switches to TLS first, for the server of that name.
async fn imap_greeting<T: Transport>(
    http: &T,
    mut connection: Connection,
    upgrade: Option<&str>,
) -> Result<Connection, Refusal> {
    let greeting = connection.line().await?;
    // `PREAUTH` skips the sign-in, and with it the switch to TLS: nothing a mail client can use.
    if !greeting.to_ascii_uppercase().starts_with("* OK") {
        return Err(Refusal::Failed(format!("the server says {greeting:?}")));
    }
    if let Some(host) = upgrade {
        connection.say("d1 STARTTLS").await?;
        if !imap_answer(&mut connection, "d1").await?.done {
            return Err(failed("the server offers no encryption"));
        }
        connection = connection.encrypt(http, host).await?;
    }
    Ok(connection)
}

async fn imap(mut connection: Connection, login: (&str, &str)) -> Result<Connection, Refusal> {
    connection.say("d2 CAPABILITY").await?;
    let offers = imap_answer(&mut connection, "d2").await?.lines;
    let answer = if has(&offers, "AUTH=PLAIN") {
        connection.say("d3 AUTHENTICATE PLAIN").await?;
        let asked = connection.line().await?;
        if !asked.starts_with('+') {
            return Err(failed("the server does not go on with the sign-in"));
        }
        connection.say(&plain(login)).await?;
        imap_answer(&mut connection, "d3").await?
    } else if has(&offers, "LOGINDISABLED") {
        let reason = "the server offers no sign-in with a password";
        return Err(Refusal::NotPermitted(reason.to_owned()));
    } else {
        let (username, password) = (quoted(login.0)?, quoted(login.1)?);
        connection
            .say(&format!("d3 LOGIN {username} {password}"))
            .await?;
        imap_answer(&mut connection, "d3").await?
    };
    signed_in(connection, answer)
}

/// `XOAUTH2`, as Microsoft and Google document it.
async fn imap_with_token(
    mut connection: Connection,
    (address, token): (&str, &str),
) -> Result<Connection, Refusal> {
    connection.say("d3 AUTHENTICATE XOAUTH2").await?;
    if !connection.line().await?.starts_with('+') {
        return Err(failed("the server takes no sign-in with a token"));
    }
    let login = format!("user={address}\x01auth=Bearer {token}\x01\x01");
    connection.say(&STANDARD.encode(login)).await?;
    let answer = imap_answer(&mut connection, "d3").await?;
    signed_in(connection, answer)
}

fn signed_in(connection: Connection, answer: Answer) -> Result<Connection, Refusal> {
    if answer.done {
        return Ok(connection);
    }
    // RFC 5530 names what has nothing to do with the password.
    let busy = ["UNAVAILABLE", "INUSE", "LIMIT", "SERVERBUG"];
    if busy
        .iter()
        .any(|code| answer.text.contains(&format!("[{code}]")))
    {
        return Err(Refusal::Failed(answer.text));
    }
    Err(Refusal::Unauthorized)
}

struct Answer {
    done: bool,
    /// What the server says to the command itself.
    text: String,
    /// What it said before that.
    lines: String,
}

/// Reads up to the server's answer to the command `tag`.
async fn imap_answer(connection: &mut Connection, tag: &str) -> Result<Answer, Refusal> {
    let mut lines = String::new();
    loop {
        let line = connection.line().await?;
        if let Some(text) = line.strip_prefix(tag).and_then(|l| l.strip_prefix(' ')) {
            let done = text
                .get(..2)
                .is_some_and(|word| word.eq_ignore_ascii_case("OK"));
            let text = text.to_owned();
            return Ok(Answer { done, text, lines });
        }
        // Why a token was refused; the server says so to the command once it has an answer.
        if line.starts_with('+') {
            connection.say("").await?;
        }
        lines.push_str(&line);
        lines.push('\n');
    }
}

/// An IMAP quoted string.
fn quoted(text: &str) -> Result<String, Refusal> {
    if !text.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
        let reason = "this server takes only plain letters, digits and signs in a password";
        return Err(Refusal::NotPermitted(reason.to_owned()));
    }
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{escaped}\""))
}

/// Does not name this device: the server knows its address anyway.
const EHLO: &str = "EHLO [127.0.0.1]";

/// With `upgrade`, switches to TLS first, for the server of that name.
async fn smtp_greeting<T: Transport>(
    http: &T,
    mut connection: Connection,
    upgrade: Option<&str>,
) -> Result<Connection, Refusal> {
    smtp_expect(&mut connection, "220").await?;
    if let Some(host) = upgrade {
        connection.say(EHLO).await?;
        smtp_expect(&mut connection, "250").await?;
        connection.say("STARTTLS").await?;
        if smtp_answer(&mut connection).await?.0 != "220" {
            return Err(failed("the server offers no encryption"));
        }
        connection = connection.encrypt(http, host).await?;
    }
    Ok(connection)
}

async fn smtp(mut connection: Connection, login: (&str, &str)) -> Result<Connection, Refusal> {
    connection.say(EHLO).await?;
    let offers = smtp_expect(&mut connection, "250").await?;
    let methods = offers
        .lines()
        .find(|line| {
            line.split(' ')
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case("AUTH"))
        })
        .unwrap_or_default();
    let (code, text) = if has(methods, "PLAIN") {
        connection
            .say(&format!("AUTH PLAIN {}", plain(login)))
            .await?;
        smtp_answer(&mut connection).await?
    } else if has(methods, "LOGIN") {
        connection.say("AUTH LOGIN").await?;
        smtp_expect(&mut connection, "334").await?;
        connection.say(&STANDARD.encode(login.0)).await?;
        smtp_expect(&mut connection, "334").await?;
        connection.say(&STANDARD.encode(login.1)).await?;
        smtp_answer(&mut connection).await?
    } else {
        let reason = "the server offers no sign-in with a password";
        return Err(Refusal::NotPermitted(reason.to_owned()));
    };
    match code.as_bytes() {
        b"235" => Ok(connection),
        [b'5', ..] => Err(Refusal::Unauthorized),
        _ => Err(Refusal::Failed(format!("{code} {text}"))),
    }
}

async fn smtp_expect(connection: &mut Connection, expected: &str) -> Result<String, Refusal> {
    let (code, text) = smtp_answer(connection).await?;
    if code == expected {
        return Ok(text);
    }
    Err(Refusal::Failed(format!("the server says {code} {text}")))
}

/// The code of the server's answer, and its lines.
async fn smtp_answer(connection: &mut Connection) -> Result<(String, String), Refusal> {
    let mut text = Vec::new();
    loop {
        let line = connection.line().await?;
        let (Some(code), rest) = (line.get(..3), line.get(3..).unwrap_or_default()) else {
            return Err(Refusal::Failed(format!("the server says {line:?}")));
        };
        text.push(rest.get(1..).unwrap_or_default().to_owned());
        if !rest.starts_with('-') {
            return Ok((code.to_owned(), text.join("\n")));
        }
    }
}

/// Base64 as messages carry it: lines of 76 characters (RFC 2045).
pub(crate) fn base64_lines(bytes: &[u8]) -> String {
    let lines: Vec<_> = bytes.chunks(57).map(|line| STANDARD.encode(line)).collect();
    lines.join("\r\n")
}
