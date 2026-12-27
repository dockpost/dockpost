//! Changes, drafts and messages wait in the cache until the server has them, so
//! nothing the user did is lost while offline. [`Core::flush`] replays them in order;
//! a retry after a lost answer never sends a message twice, because the provider
//! sends idempotently by `Message-ID`.

use std::path::PathBuf;

use dockpost_cache::{Draft, DraftFile, Holder, Queued};
use dockpost_model::AccountId;
use serde::{Deserialize, Serialize};

use crate::addons::{EmailUpdate, File, Instance, Outgoing, store};
use crate::http::Transport;
use crate::{Core, Error, ErrorInfo, oauth, render};

const UPDATE: &str = "update";
const SEND: &str = "send";
const REMOVE: &str = "remove";
/// Like `REMOVE`, for an email the user saw: a refusal brings it back.
const DELETE: &str = "delete";
/// The most files one message holds, in MB (ADR 13).
const MAX_FILES_MB: u64 = 50;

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

impl<T: Transport> Core<T> {
    /// Queues a change to an email and shows it in the cache at once. The returned
    /// error is the server's refusal, if it answered right away.
    pub(crate) async fn queue_update(
        &self,
        id: &AccountId,
        email: &str,
        update: EmailUpdate,
    ) -> Result<(), Error> {
        self.queue_change(id, email, update, UPDATE).await
    }

    /// Queues the removal of an email for good. Until the server has done it, the cache
    /// keeps the email in no mailbox, so a refusal can bring it back.
    pub(crate) async fn queue_removal(&self, id: &AccountId, email: &str) -> Result<(), Error> {
        let nowhere = EmailUpdate {
            mailboxes: Some(Vec::new()),
            seen: None,
            flagged: None,
        };
        self.queue_change(id, email, nowhere, DELETE).await
    }

    async fn queue_change(
        &self,
        id: &AccountId,
        email: &str,
        update: EmailUpdate,
        kind: &str,
    ) -> Result<(), Error> {
        {
            let mut cache = self.cache();
            let before = cache.email(id, email)?.map(|mut cached| {
                let before = Before {
                    mailboxes: cached.mailboxes.clone(),
                    seen: cached.flags.seen,
                    flagged: cached.flags.flagged,
                };
                if let Some(mailboxes) = &update.mailboxes {
                    cached.mailboxes = mailboxes.clone();
                }
                cached.flags.seen = update.seen.unwrap_or(cached.flags.seen);
                cached.flags.flagged = update.flagged.unwrap_or(cached.flags.flagged);
                (before, cached)
            });
            let before = match before {
                Some((before, cached)) => {
                    let from = (before.mailboxes.as_slice(), before.seen);
                    for (mailbox, total, unread) in
                        count_changes(from, (&cached.mailboxes, cached.flags.seen))
                    {
                        cache.adjust_counts(id, &mailbox, total, unread)?;
                    }
                    cache.upsert_emails(&[cached])?;
                    Some(before)
                }
                None => None,
            };
            let change = Change {
                email: email.to_owned(),
                mailboxes: update.mailboxes,
                seen: update.seen,
                flagged: update.flagged,
                before,
            };
            cache.enqueue(id, kind, &to_json(&change))?;
        }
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

    /// Moves a draft into the outbox and tries to send it. Returns whether it is still
    /// waiting there, such as while offline.
    pub(crate) async fn send_draft(&self, id: &AccountId, draft: &str) -> Result<bool, Error> {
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
            let domain = account
                .name
                .rsplit_once('@')
                .map_or("dockpost.invalid", |(_, d)| d);
            let sending = Sending {
                message_id: format!("{}@{domain}", oauth::random_token()?),
                message,
                draft: stored.remote_id,
            };
            let entry = cache.enqueue(id, SEND, &to_json(&sending))?;
            cache.move_files(Holder::Draft(id, draft), Holder::Outbox(entry))?;
            cache.remove_draft(id, draft)?;
            entry
        };
        self.flush_now(id).await?;
        Ok(self.cache().outbox(id)?.iter().any(|q| q.id == entry))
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
                }
            })
            .collect())
    }

    /// Tries a refused message again, or turns it back into a draft to edit.
    pub(crate) async fn resolve(
        &self,
        id: &AccountId,
        entry: i64,
        edit: bool,
    ) -> Result<(), Error> {
        {
            let cache = self.cache();
            let queued = cache
                .outbox(id)?
                .into_iter()
                .find(|q| q.id == entry && q.kind == SEND)
                .ok_or_else(|| {
                    Error::InvalidParams(format!("there is no outgoing message {entry}"))
                })?;
            if !edit {
                cache.retry(entry)?;
            } else {
                let sending: Sending = from_json(&queued.payload);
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
            }
        }
        self.flush_now(id).await
    }

    /// Flushes now; being offline is no error, as everything stays queued. Returns the
    /// first refusal from the server.
    async fn flush_now(&self, id: &AccountId) -> Result<(), Error> {
        match self.flush(id).await {
            Ok(refusals) => refusals.into_iter().next().map_or(Ok(()), Err),
            Err(error) if error.is_temporary() => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Saves changed drafts, then replays the outbox in order. Stops at the first
    /// temporary failure and returns it; refusals are dealt with and returned in a list.
    pub(crate) async fn flush(&self, id: &AccountId) -> Result<Vec<Error>, Error> {
        let _one_at_a_time = self.flushing.lock().await;
        let (drafts, queued) = {
            let cache = self.cache();
            let drafts: Vec<Draft> = cache.drafts(id)?.into_iter().filter(|d| !d.saved).collect();
            let queued: Vec<Queued> = cache
                .outbox(id)?
                .into_iter()
                .filter(|q| !q.failed)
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
            let outgoing = outgoing(
                &draft_message_id(&draft, &account.name),
                message,
                draft.remote_id.clone(),
            );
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
                    self.submit(&mut provider, entry.id, from_json(&entry.payload))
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

    async fn submit(
        &self,
        provider: &mut Instance<T>,
        entry: i64,
        sending: Sending,
    ) -> Result<(), Error> {
        let html = sending.message.html.clone();
        let message = outgoing(&sending.message_id, sending.message, sending.draft);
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
