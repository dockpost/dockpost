//! Changes, drafts and messages wait in the cache until the server has them, so
//! nothing the user did is lost while offline. [`Core::flush`] replays them in order;
//! a retry after a lost answer never sends a message twice, because the provider
//! sends idempotently by `Message-ID`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use dockpost_cache::{Cache, Draft, DraftFile, Holder, Queued};
use dockpost_model::{Account, AccountId, Email, Mailbox, Role, Timestamp};
use serde::{Deserialize, Serialize};

use crate::addons::{EmailUpdate, File, Instance, Outgoing, store};
use crate::http::Transport;
use crate::{Core, Error, ErrorInfo, oauth, render};

pub(crate) const UPDATE: &str = "update";
const SEND: &str = "send";
const REMOVE: &str = "remove";
/// Like `REMOVE`, for an email the user saw: a refusal brings it back.
const DELETE: &str = "delete";
/// The most files one message holds, in MB (ADR 13).
const MAX_FILES_MB: u64 = 50;
/// A message held back no longer than this waits for an undo, not for a time the user chose.
const UNDO_MS: i64 = 15_000;
const MAX_NAP: Duration = Duration::from_secs(30);
/// How long quitting waits for a message that was just sent.
const LAST_SEND: Duration = Duration::from_secs(20);

/// A message as views write it, and as drafts and the outbox keep it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Message {
    #[serde(default)]
    pub to: Vec<Recipient>,
    #[serde(default)]
    pub cc: Vec<Recipient>,
    #[serde(default)]
    pub bcc: Vec<Recipient>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub text: String,
    /// The formatted body, with `text` as its plain-text alternative. Sanitized on saving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// The email this one answers.
    #[serde(default)]
    pub reply_to_email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipient {
    #[serde(default)]
    pub name: Option<String>,
    pub email: String,
}

/// A queued flag or mailbox change, with what it replaced so a refusal can restore it.
#[derive(Serialize, Deserialize)]
struct Change {
    email: String,
    mailboxes: Option<Vec<String>>,
    seen: Option<bool>,
    flagged: Option<bool>,
    before: Option<Before>,
}

#[derive(Serialize, Deserialize)]
struct Before {
    mailboxes: Vec<String>,
    seen: bool,
    flagged: bool,
}

#[derive(Serialize, Deserialize)]
struct Sending {
    message_id: String,
    message: Message,
    /// The server copy of the draft it was written as.
    draft: Option<String>,
    /// When it may go out, in milliseconds since the Unix epoch; at once without one.
    #[serde(default)]
    send_at: Option<i64>,
    /// The iCalendar object that goes along to the guests of a meeting.
    // ponytail: turned into a draft to edit, the message goes on without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calendar: Option<String>,
}

impl Sending {
    fn is_due(&self, now: i64) -> bool {
        self.send_at.is_none_or(|at| at <= now)
    }
}

/// One entry of the outbox, as views see it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: i64,
    pub subject: String,
    pub to: Vec<Recipient>,
    pub attempts: u32,
    pub error: Option<ErrorInfo>,
    pub failed: bool,
    /// When it goes out, if it is held back until then.
    pub send_at: Option<String>,
    /// The server's copy of the draft it was written as, which goes when it is sent.
    pub remote_id: Option<String>,
}

impl Error {
    /// Whether the same call may succeed later: the server or the network failed,
    /// not the request.
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            Error::Unreachable(_)
                | Error::Http(_)
                | Error::Unauthorized
                | Error::MissingCredentials
                | Error::Addon(_)
        )
    }
}

/// Puts the changes still waiting in the outbox over what the server sent: its answer may be
/// older than them, and the email would go back to where it was for a moment.
pub(crate) fn keep_queued(
    cache: &Cache,
    id: &AccountId,
    emails: &mut [Email],
) -> Result<(), Error> {
    for queued in cache.outbox(id)? {
        if queued.failed || ![UPDATE, DELETE].contains(&queued.kind.as_str()) {
            continue;
        }
        let change: Change = from_json(&queued.payload);
        let Some(email) = emails.iter_mut().find(|e| e.remote_id == change.email) else {
            continue;
        };
        if let Some(mailboxes) = change.mailboxes {
            email.mailboxes = mailboxes;
        }
        email.flags.seen = change.seen.unwrap_or(email.flags.seen);
        email.flags.flagged = change.flagged.unwrap_or(email.flags.flagged);
    }
    Ok(())
}

/// What [`Cache::changes`] says, or none while the server has yet to hear of a change.
pub(crate) fn settled(cache: &Cache, id: &AccountId) -> Result<Option<u64>, Error> {
    let waits = |q: &Queued| !q.failed && [UPDATE, DELETE].contains(&q.kind.as_str());
    Ok((!cache.outbox(id)?.iter().any(waits)).then(|| cache.changes()))
}

/// Shows changed emails in the cache and queues what the server has to be told.
pub(crate) fn enqueue_changes(
    cache: &mut Cache,
    id: &AccountId,
    changes: &[(String, EmailUpdate)],
    kind: &str,
) -> Result<(), Error> {
    let (mut shown, mut counts, mut payloads) = (Vec::new(), Vec::new(), Vec::new());
    // Each once, or it would count twice.
    for (email, update) in changes
        .iter()
        .map(|(e, u)| (e, u))
        .collect::<BTreeMap<_, _>>()
    {
        let mut before = None;
        if let Some(mut cached) = cache.email(id, email)? {
            let was = Before {
                mailboxes: cached.mailboxes.clone(),
                seen: cached.flags.seen,
                flagged: cached.flags.flagged,
            };
            if let Some(mailboxes) = &update.mailboxes {
                cached.mailboxes = mailboxes.clone();
            }
            cached.flags.seen = update.seen.unwrap_or(cached.flags.seen);
            cached.flags.flagged = update.flagged.unwrap_or(cached.flags.flagged);
            let from = (was.mailboxes.as_slice(), was.seen);
            counts.extend(count_changes(from, (&cached.mailboxes, cached.flags.seen)));
            shown.push(cached);
            before = Some(was);
        }
        payloads.push(to_json(&Change {
            email: email.clone(),
            mailboxes: update.mailboxes.clone(),
            seen: update.seen,
            flagged: update.flagged,
            before,
        }));
    }
    Ok(cache.change_emails(id, &shown, &counts, kind, &payloads)?)
}

impl<T: Transport> Core<T> {
    /// Queues a change to an email and shows it in the cache at once. The returned
    /// error is the server's refusal, if it answered right away.
    pub(crate) async fn queue_update(
        &self,
        id: &AccountId,
        email: &str,
        update: EmailUpdate,
    ) -> Result<(), Error> {
        self.queue_changes(id, &[(email.to_owned(), update)], UPDATE)
            .await
    }

    /// Marks many emails at once: they all show it before the server hears of the first.
    pub(crate) async fn queue_marks(
        &self,
        id: &AccountId,
        emails: Vec<String>,
        seen: Option<bool>,
        flagged: Option<bool>,
    ) -> Result<(), Error> {
        let marked = |email| {
            let update = EmailUpdate {
                mailboxes: None,
                seen,
                flagged,
            };
            (email, update)
        };
        let changes: Vec<_> = emails.into_iter().map(marked).collect();
        self.queue_changes(id, &changes, UPDATE).await
    }

    /// Moves many emails at once. Those in `from` leave only that mailbox, unless they go into
    /// the trash or junk; any other email leaves all it is in.
    pub(crate) async fn queue_moves(
        &self,
        id: &AccountId,
        emails: Vec<String>,
        from: Option<&str>,
        to: &str,
    ) -> Result<(), Error> {
        let folders = self.cache().mailboxes(id)?;
        let target = folders.iter().find(|f| f.remote_id == to);
        let target =
            target.ok_or_else(|| Error::InvalidParams("there is no such folder".to_owned()))?;
        let alone = matches!(target.role, Some(Role::Trash | Role::Junk));
        let mut changes = Vec::new();
        for email in emails {
            let mut mailboxes = Vec::new();
            if let (false, Some(from), Some(cached)) =
                (alone, from, self.cache().email(id, &email)?)
                && cached.mailboxes.iter().any(|m| m == from)
            {
                mailboxes = cached.mailboxes;
                mailboxes.retain(|m| m != from && m != to);
            }
            mailboxes.push(to.to_owned());
            let update = EmailUpdate {
                mailboxes: Some(mailboxes),
                seen: None,
                flagged: None,
            };
            changes.push((email, update));
        }
        self.queue_changes(id, &changes, UPDATE).await
    }

    /// Queues the removal of an email for good. Until the server has done it, the cache
    /// keeps the email in no mailbox, so a refusal can bring it back.
    pub(crate) async fn queue_removal(&self, id: &AccountId, email: &str) -> Result<(), Error> {
        let nowhere = EmailUpdate {
            mailboxes: Some(Vec::new()),
            seen: None,
            flagged: None,
        };
        self.queue_changes(id, &[(email.to_owned(), nowhere)], DELETE)
            .await
    }

    async fn queue_changes(
        &self,
        id: &AccountId,
        changes: &[(String, EmailUpdate)],
        kind: &str,
    ) -> Result<(), Error> {
        enqueue_changes(&mut self.cache(), id, changes, kind)?;
        self.flush_now(id).await
    }

    /// Keeps a draft locally, then tries to save it to the server. Returns its ID.
    pub(crate) async fn save_draft(
        &self,
        id: &AccountId,
        draft: Option<String>,
        mut message: Message,
    ) -> Result<String, Error> {
        self.account(id)?;
        message.html = message.html.as_deref().map(render::outgoing);
        let draft = {
            let cache = self.cache();
            let existing =
                match &draft {
                    Some(draft) => Some(cache.draft(id, draft)?.ok_or_else(|| {
                        Error::InvalidParams(format!("there is no draft {draft}"))
                    })?),
                    None => None,
                };
            let updated_at_ms = now_ms().max(existing.as_ref().map_or(0, |d| d.updated_at_ms + 1));
            let draft = Draft {
                id: match existing.as_ref() {
                    Some(d) => d.id.clone(),
                    None => oauth::random_token()?,
                },
                account: id.clone(),
                message: to_json(&message),
                remote_id: existing.and_then(|d| d.remote_id),
                saved: false,
                updated_at_ms,
            };
            cache.put_draft(&draft)?;
            draft.id
        };
        self.flush_now(id).await.map(|()| draft)
    }

    /// The files attached to a draft, which must exist.
    pub(crate) fn draft_files(&self, id: &AccountId, draft: &str) -> Result<Vec<DraftFile>, Error> {
        let cache = self.cache();
        if cache.draft(id, draft)?.is_none() {
            return Err(Error::InvalidParams(format!("there is no draft {draft}")));
        }
        Ok(cache.files(Holder::Draft(id, draft))?)
    }

    /// The draft's files, if its account can send any at all: a message never loses its
    /// files on the way.
    pub(crate) fn may_attach(&self, id: &AccountId, draft: &str) -> Result<Vec<DraftFile>, Error> {
        let account = self.account(id)?;
        if !self.provider(&account.provider)?.sends_files() {
            return Err(Error::FilesUnsupported);
        }
        self.draft_files(id, draft)
    }

    /// Copies the files the user chose into the draft: all of them, or none if they are too
    /// large together.
    pub async fn attach_files(
        &self,
        id: &AccountId,
        draft: &str,
        paths: &[PathBuf],
    ) -> Result<(), Error> {
        let unreadable = |path: &PathBuf, e: std::io::Error| {
            Error::Addon(format!("cannot read {}: {e}", path.display()))
        };
        let mut total = size(&self.may_attach(id, draft)?);
        for path in paths {
            total += std::fs::metadata(path)
                .map_err(|e| unreadable(path, e))?
                .len();
        }
        fits(total)?;
        let mut files = Vec::new();
        for path in paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let media_type = mime_guess::from_path(path).first_or_octet_stream();
            let content = std::fs::read(path).map_err(|e| unreadable(path, e))?;
            files.push((name.into_owned(), media_type.to_string(), content));
        }
        let cache = self.cache();
        for (name, media_type, content) in &files {
            cache.add_file(id, draft, name, media_type, content)?;
        }
        Ok(())
    }

    /// Hands the files of one draft to another, such as when the user switches the sender.
    pub(crate) fn hand_over_files(
        &self,
        (from_account, from): (&AccountId, &str),
        (id, draft): (&AccountId, &str),
    ) -> Result<(), Error> {
        let files = self.draft_files(from_account, from)?;
        if files.is_empty() || (from_account, from) == (id, draft) {
            return Ok(());
        }
        fits(size(&files) + size(&self.may_attach(id, draft)?))?;
        self.cache()
            .move_files(Holder::Draft(from_account, from), Holder::Draft(id, draft))?;
        Ok(())
    }

    /// Takes a draft written elsewhere over to be continued here: its text, recipients and
    /// files. Returns the ID of the draft that replaces it once it is saved or sent.
    pub(crate) async fn edit_draft(&self, id: &AccountId, email: &str) -> Result<String, Error> {
        let (cached, sends_files) = {
            let account = self.account(id)?;
            let cache = self.cache();
            let mut drafts = cache.drafts(id)?.into_iter();
            if let Some(own) = drafts.find(|d| d.remote_id.as_deref() == Some(email)) {
                return Ok(own.id);
            }
            let folder = |m: &Mailbox| m.role == Some(Role::Drafts);
            let folders = cache.mailboxes(id)?;
            let cached = cache.email(id, email)?.filter(|e| {
                // Only a draft: what this replaces is removed from the server.
                e.flags.draft
                    || (folders.iter()).any(|m| folder(m) && e.mailboxes.contains(&m.remote_id))
            });
            let cached = cached
                .ok_or_else(|| Error::InvalidParams(format!("the email {email} is no draft")))?;
            (cached, self.provider(&account.provider)?.sends_files())
        };
        let mut provider = self.start(id).await?;
        let gone = || Error::InvalidParams(format!("the server has no draft {email} any more"));
        let body = provider.body(email).await?.ok_or_else(gone)?;
        let to = provider.recipients(email).await?;
        let files = self.files_of(&mut provider, email, 0).await?;
        if !files.is_empty() && !sends_files {
            return Err(Error::FilesUnsupported);
        }
        let answers = provider.headers(email, &["In-Reply-To"]).await?;
        let reply_to_email = if answers.is_empty() {
            None
        } else {
            // ponytail: the newest message of the conversation, which the draft almost always
            // answers; the exact one needs a lookup by Message-ID.
            self.cache().newest_before(&cached)?
        };
        let list = |addresses: Vec<store::Address>| {
            let recipient = |a: store::Address| Recipient {
                name: a.name,
                email: a.email,
            };
            addresses.into_iter().map(recipient).collect()
        };
        let known = cached.to.into_iter().map(|a| store::Address {
            name: a.name,
            email: a.email,
        });
        let (to, cc, bcc) = match to {
            Some(all) => (all.to, all.cc, all.bcc),
            None => (known.collect(), Vec::new(), Vec::new()),
        };
        let html = body.html.as_deref().map(render::outgoing);
        let message = Message {
            to: list(to),
            cc: list(cc),
            bcc: list(bcc),
            subject: cached.subject,
            text: match (body.text, &html) {
                (Some(text), _) => text,
                (None, html) => render::words(html.as_deref(), None),
            },
            html,
            reply_to_email,
        };
        let draft = Draft {
            id: oauth::random_token()?,
            account: id.clone(),
            message: to_json(&message),
            remote_id: Some(email.to_owned()),
            // As the server has it: nothing to save until the user changes something.
            saved: true,
            updated_at_ms: now_ms(),
        };
        let cache = self.cache();
        cache.put_draft(&draft)?;
        for file in &files {
            cache.add_file(id, &draft.id, &file.name, &file.media_type, &file.content)?;
        }
        Ok(draft.id)
    }

    /// Forgets a draft here and leaves the server's copy, such as one opened but not changed.
    pub(crate) fn let_go_of_draft(&self, id: &AccountId, draft: &str) -> Result<(), Error> {
        let cache = self.cache();
        let unchanged = cache
            .draft(id, draft)?
            .is_none_or(|d| d.saved && d.remote_id.is_some());
        if !unchanged {
            return Err(Error::InvalidParams(format!(
                "the server does not have the draft {draft} as it is here"
            )));
        }
        Ok(cache.remove_draft(id, draft)?)
    }

    /// Whether saving the draft would take files from the server's copy, which were written
    /// into it elsewhere: Dockpost saves drafts without their files. Such a draft stays here
    /// until it is sent.
    fn would_lose_files(cache: &Cache, draft: &Draft) -> Result<bool, Error> {
        let Some(remote) = &draft.remote_id else {
            return Ok(false);
        };
        let theirs = cache.email(&draft.account, remote)?;
        Ok(theirs.is_some_and(|e| e.has_attachment)
            && !cache
                .files(Holder::Draft(&draft.account, &draft.id))?
                .is_empty())
    }

    /// Drops a draft here and, once the server is reachable, there.
    pub(crate) async fn discard_draft(&self, id: &AccountId, draft: &str) -> Result<(), Error> {
        {
            let cache = self.cache();
            if let Some(remote) = cache.draft(id, draft)?.and_then(|d| d.remote_id) {
                cache.enqueue(id, REMOVE, &to_json(&remote))?;
            }
            cache.remove_draft(id, draft)?;
        }
        self.flush_now(id).await
    }

    /// Moves a draft into the outbox and tries to send it, or holds it back until `send_at`.
    /// Returns its entry if it is still waiting there, such as while offline.
    pub(crate) async fn send_draft(
        &self,
        id: &AccountId,
        draft: &str,
        send_at: Option<Timestamp>,
    ) -> Result<Option<i64>, Error> {
        let send_at = send_at
            .map(|at| at.as_millisecond())
            .filter(|at| *at > now_ms());
        let account = self.account(id)?;
        let entry = {
            let cache = self.cache();
            let stored = cache
                .draft(id, draft)?
                .ok_or_else(|| Error::InvalidParams(format!("there is no draft {draft}")))?;
            let message: Message = from_json(&stored.message);
            if message.to.is_empty() && message.cc.is_empty() && message.bcc.is_empty() {
                return Err(Error::InvalidParams(
                    "mail.send: the message has no recipient".into(),
                ));
            }
            let sending = Sending {
                message_id: new_message_id(&account)?,
                message,
                draft: stored.remote_id,
                send_at,
                calendar: None,
            };
            let entry = cache.enqueue(id, SEND, &to_json(&sending))?;
            cache.move_files(Holder::Draft(id, draft), Holder::Outbox(entry))?;
            cache.remove_draft(id, draft)?;
            entry
        };
        if send_at.is_some() {
            self.held.notify_one();
            return Ok(Some(entry));
        }
        self.flush_now(id).await?;
        let waits = self.cache().outbox(id)?.iter().any(|q| q.id == entry);
        Ok(waits.then_some(entry))
    }

    /// Puts a message to the guests of a meeting into the outbox.
    pub(crate) fn enqueue_meeting(
        &self,
        account: &Account,
        message: Message,
        calendar: String,
    ) -> Result<(), Error> {
        let sending = Sending {
            message_id: new_message_id(account)?,
            message,
            draft: None,
            send_at: None,
            calendar: Some(calendar),
        };
        (self.cache()).enqueue(&account.id, SEND, &to_json(&sending))?;
        Ok(())
    }

    /// Waits until a message held back becomes due, and returns the accounts whose turn it
    /// is, for their sync to send it. `since` is where the last call stopped.
    pub async fn next_due(&self, since: &mut i64) -> Vec<AccountId> {
        loop {
            let now = now_ms();
            let held = self.held_until().unwrap_or_default();
            let due: Vec<_> = held
                .iter()
                .filter(|(_, at)| (*since + 1..=now).contains(at))
                .map(|(id, _)| id.clone())
                .collect();
            *since = now.max(*since);
            if !due.is_empty() {
                return due;
            }
            // At most half a minute at a time: the timer stands still while the computer sleeps.
            let wait = match held.iter().map(|(_, at)| at - now).filter(|w| *w > 0).min() {
                Some(ms) => Duration::from_millis(ms.unsigned_abs()).min(MAX_NAP),
                None => Duration::MAX,
            };
            let _ = tokio::time::timeout(wait, self.held.notified()).await;
        }
    }

    /// The accounts with a message held back, and until when each waits.
    fn held_until(&self) -> Result<Vec<(AccountId, i64)>, Error> {
        let mut held = Vec::new();
        for account in self.accounts()? {
            for entry in self.cache().outbox(&account.id)? {
                if entry.kind == SEND && !entry.failed {
                    let at = from_json::<Sending>(&entry.payload).send_at;
                    held.extend(at.map(|at| (account.id.clone(), at)));
                }
            }
        }
        Ok(held)
    }

    /// Whether a message waits only for the seconds in which it can be undone.
    pub fn has_undoable(&self) -> bool {
        let now = now_ms();
        self.held_until()
            .is_ok_and(|held| held.iter().any(|(_, at)| (now..now + UNDO_MS).contains(at)))
    }

    /// Sends what waits only for the seconds in which it can be undone, before the app quits.
    /// What does not get out in time goes at the next start.
    pub async fn send_undoable(&self) {
        let now = now_ms();
        let send = async {
            for (id, at) in self.held_until().unwrap_or_default() {
                if (now..now + UNDO_MS).contains(&at) {
                    let _ = self.flush_until(&id, now + UNDO_MS).await;
                }
            }
        };
        let _ = tokio::time::timeout(LAST_SEND, send).await;
    }

    /// The messages waiting to be sent, failed ones included.
    pub(crate) fn outbox(&self, id: &AccountId) -> Result<Vec<QueuedMessage>, Error> {
        let queued = self.cache().outbox(id)?;
        Ok(queued
            .into_iter()
            .filter(|q| q.kind == SEND)
            .map(|q| {
                let sending: Sending = from_json(&q.payload);
                QueuedMessage {
                    id: q.id,
                    subject: sending.message.subject,
                    to: sending.message.to,
                    attempts: q.attempts,
                    // Entries from before error codes hold only the message.
                    error: q.error.map(|e| {
                        serde_json::from_str(&e).unwrap_or(ErrorInfo::new("unknown", e, &[]))
                    }),
                    failed: q.failed,
                    send_at: sending
                        .send_at
                        .and_then(|at| Timestamp::from_millisecond(at).ok())
                        .map(|at| at.to_string()),
                    remote_id: sending.draft,
                }
            })
            .collect())
    }

    /// Sends a waiting message now, or turns it back into a draft to edit and returns that.
    pub(crate) async fn resolve(
        &self,
        id: &AccountId,
        entry: i64,
        edit: bool,
    ) -> Result<Option<String>, Error> {
        {
            // A message on its way out is either sent or here, never both.
            let _not_while_sending = self.flushing.lock().await;
            let cache = self.cache();
            let queued = cache
                .outbox(id)?
                .into_iter()
                .find(|q| q.id == entry && q.kind == SEND)
                .ok_or_else(|| {
                    Error::InvalidParams(format!("there is no outgoing message {entry}"))
                })?;
            let mut sending: Sending = from_json(&queued.payload);
            if !edit {
                sending.send_at = None;
                cache.retry(entry, &to_json(&sending))?;
            } else {
                let draft = Draft {
                    id: oauth::random_token()?,
                    account: id.clone(),
                    message: to_json(&sending.message),
                    remote_id: sending.draft,
                    saved: false,
                    updated_at_ms: now_ms(),
                };
                cache.put_draft(&draft)?;
                cache.move_files(Holder::Outbox(entry), Holder::Draft(id, &draft.id))?;
                cache.dequeue(entry)?;
                // The next flush saves it to the server; the user goes on writing at once.
                return Ok(Some(draft.id));
            }
        }
        self.flush_now(id).await.map(|()| None)
    }

    /// Flushes now; being offline is no error, as everything stays queued. Returns the
    /// first refusal from the server.
    pub(crate) async fn flush_now(&self, id: &AccountId) -> Result<(), Error> {
        match self.flush(id).await {
            Ok(refusals) => refusals.into_iter().next().map_or(Ok(()), Err),
            Err(error) if error.is_temporary() => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Saves changed drafts, then replays the outbox in order. Stops at the first
    /// temporary failure and returns it; refusals are dealt with and returned in a list.
    pub(crate) async fn flush(&self, id: &AccountId) -> Result<Vec<Error>, Error> {
        self.flush_until(id, now_ms()).await
    }

    /// A flush that sends the messages held back until `now` at the latest.
    async fn flush_until(&self, id: &AccountId, now: i64) -> Result<Vec<Error>, Error> {
        let _one_at_a_time = self.flushing.lock().await;
        let (drafts, queued) = {
            let cache = self.cache();
            let mut drafts = Vec::new();
            for draft in cache.drafts(id)?.into_iter().filter(|d| !d.saved) {
                if !Self::would_lose_files(&cache, &draft)? {
                    drafts.push(draft);
                }
            }
            let queued: Vec<Queued> = cache
                .outbox(id)?
                .into_iter()
                .filter(|q| !q.failed)
                .filter(|q| q.kind != SEND || from_json::<Sending>(&q.payload).is_due(now))
                .collect();
            (drafts, queued)
        };
        if drafts.is_empty() && queued.is_empty() {
            return Ok(Vec::new());
        }
        let account = self.account(id)?;
        let mut provider = self
            .provider(&account.provider)?
            .start(self.http.clone(), &account)
            .await?;
        let mut refusals = Vec::new();

        for draft in drafts {
            let message: Message = from_json(&draft.message);
            let html = message.html.clone();
            let mut outgoing = outgoing(
                &draft_message_id(&draft, &account.name),
                message,
                draft.remote_id.clone(),
            );
            outgoing.from = self.named_sender(&account)?;
            match provider.save_draft(&outgoing, html.as_deref()).await {
                Ok(remote) => {
                    self.cache()
                        .draft_saved(id, &draft.id, draft.updated_at_ms, &remote)?
                }
                Err(error) if error.is_temporary() => return Err(error),
                // Kept locally; the next flush tries again.
                Err(error) => refusals.push(error),
            }
        }

        for entry in queued {
            let result = match entry.kind.as_str() {
                UPDATE => {
                    let change: Change = from_json(&entry.payload);
                    let update = EmailUpdate {
                        mailboxes: change.mailboxes.clone(),
                        seen: change.seen,
                        flagged: change.flagged,
                    };
                    provider
                        .update(&change.email, &update)
                        .await
                        .inspect_err(|error| {
                            if !error.is_temporary() {
                                // The server wins: show the email as it still is there.
                                let _ = self.restore(id, &change);
                            }
                        })
                }
                SEND => {
                    self.submit(&account, &mut provider, entry.id, from_json(&entry.payload))
                        .await
                }
                DELETE => {
                    let change: Change = from_json(&entry.payload);
                    let gone = std::slice::from_ref(&change.email);
                    match provider.remove(&change.email).await {
                        Ok(()) => Ok(self.cache().remove_emails(id, gone)?),
                        Err(error) => {
                            if !error.is_temporary() {
                                let _ = self.restore(id, &change);
                            }
                            Err(error)
                        }
                    }
                }
                REMOVE => provider.remove(&from_json::<String>(&entry.payload)).await,
                other => Err(Error::Provider(format!("unknown outbox entry {other}"))),
            };
            match result {
                Ok(()) => self.cache().dequeue(entry.id)?,
                Err(error) if error.is_temporary() => {
                    self.cache().attempt_failed(
                        entry.id,
                        &to_json(&ErrorInfo::from(&error)),
                        false,
                    )?;
                    return Err(error);
                }
                Err(error) if entry.kind == SEND => {
                    // Never dropped: it waits for the user to retry or edit it.
                    self.cache().attempt_failed(
                        entry.id,
                        &to_json(&ErrorInfo::from(&error)),
                        true,
                    )?;
                    refusals.push(error);
                }
                Err(error) => {
                    self.cache().dequeue(entry.id)?;
                    refusals.push(error);
                }
            }
        }
        Ok(refusals)
    }

    /// The sender with the name the user chose; `None` leaves both to the provider.
    pub(crate) fn named_sender(&self, account: &Account) -> Result<Option<store::Address>, Error> {
        let name = self.cache().identity(&account.id)?.name;
        // An account that signs in without an address leaves the provider to pick its identity.
        let named = !name.is_empty() && account.name.contains('@');
        Ok(named.then(|| store::Address {
            name: Some(name),
            email: account.name.clone(),
        }))
    }

    async fn submit(
        &self,
        account: &Account,
        provider: &mut Instance<T>,
        entry: i64,
        sending: Sending,
    ) -> Result<(), Error> {
        let html = sending.message.html.clone();
        let mut message = outgoing(&sending.message_id, sending.message, sending.draft);
        message.from = self.named_sender(account)?;
        if let Some(calendar) = &sending.calendar {
            return provider.submit_meeting(&message, calendar).await;
        }
        let held = self.cache().files(Holder::Outbox(entry))?;
        if held.is_empty() {
            return provider.submit(&message, html.as_deref()).await;
        }
        let files: Vec<File> = held
            .iter()
            .map(|f| File {
                name: f.name.clone(),
                media_type: f.media_type.clone(),
                size: f.size,
            })
            .collect();
        let read =
            |index: usize, start, end| Ok(self.cache().file_bytes(held[index].id, start, end)?);
        provider
            .submit_files(&message, html.as_deref(), &files, read)
            .await
    }

    fn restore(&self, id: &AccountId, change: &Change) -> Result<(), Error> {
        let (Some(before), mut cache) = (&change.before, self.cache()) else {
            return Ok(());
        };
        if let Some(mut cached) = cache.email(id, &change.email)? {
            let to = (before.mailboxes.as_slice(), before.seen);
            for (mailbox, total, unread) in
                count_changes((&cached.mailboxes, cached.flags.seen), to)
            {
                cache.adjust_counts(id, &mailbox, total, unread)?;
            }
            cached.mailboxes = before.mailboxes.clone();
            cached.flags.seen = before.seen;
            cached.flags.flagged = before.flagged;
            cache.upsert_emails(&[cached])?;
        }
        Ok(())
    }
}

pub(crate) fn size(files: &[DraftFile]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

pub(crate) fn fits(bytes: u64) -> Result<(), Error> {
    if bytes > MAX_FILES_MB * 1_000_000 {
        return Err(Error::FilesTooLarge(MAX_FILES_MB));
    }
    Ok(())
}

/// A draft keeps one `Message-ID` across saves; sending gives the message a new one.
fn draft_message_id(draft: &Draft, account_name: &str) -> String {
    let domain = account_name
        .rsplit_once('@')
        .map_or("dockpost.invalid", |(_, d)| d);
    format!("draft-{}@{domain}", draft.id)
}

fn new_message_id(account: &Account) -> Result<String, Error> {
    let domain = (account.name.rsplit_once('@')).map_or("dockpost.invalid", |(_, d)| d);
    Ok(format!("{}@{domain}", oauth::random_token()?))
}

fn outgoing(message_id: &str, message: Message, draft: Option<String>) -> Outgoing {
    let list = |recipients: Vec<Recipient>| {
        recipients
            .into_iter()
            .map(|r| store::Address {
                name: r.name,
                email: r.email,
            })
            .collect()
    };
    Outgoing {
        message_id: message_id.to_owned(),
        from: None,
        to: list(message.to),
        cc: list(message.cc),
        bcc: list(message.bcc),
        subject: message.subject,
        text: message.text,
        reply_to_email: message.reply_to_email,
        draft,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn to_json<V: Serialize>(value: &V) -> String {
    serde_json::to_string(value).expect("outbox entries always serialize")
}

/// Entries are written only by this module.
fn from_json<V: for<'de> Deserialize<'de>>(json: &str) -> V {
    serde_json::from_str(json).expect("outbox entries are written by the core")
}

/// How each mailbox's total and unread count change when an email goes from `from` to
/// `to`, each its mailboxes and whether it is read: leaving or joining a mailbox, or being
/// read or unread in one it stays in.
fn count_changes(from: (&[String], bool), to: (&[String], bool)) -> Vec<(String, i64, i64)> {
    let unread = |seen: bool| i64::from(!seen);
    let mut changes = Vec::new();
    for mailbox in from.0 {
        if !to.0.contains(mailbox) {
            changes.push((mailbox.clone(), -1, -unread(from.1)));
        } else if from.1 != to.1 {
            changes.push((mailbox.clone(), 0, unread(to.1) - unread(from.1)));
        }
    }
    for mailbox in to.0 {
        if !from.0.contains(mailbox) {
            changes.push((mailbox.clone(), 1, unread(to.1)));
        }
    }
    changes
}
