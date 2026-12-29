//! The core functions add-on views may call through the SDK. Every call is
//! checked against the permissions in the calling add-on's manifest.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use base64::Engine as _;
use dockpost_addon::{Manifest, Permission};
use dockpost_cache::{DraftFile, Holder};
use dockpost_model::{AccountId, Address, Email, Mailbox};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use url::Url;

use crate::addons::{Attachment, EmailUpdate, Instance, store};
use crate::http::{HttpRequest, Method, Transport};
use crate::outbox::{Message, fits, size};
use crate::render::{self, Rendered};
use crate::{Core, Error, oauth};

/// The most emails one `mail.emails` call returns.
const MAX_PAGE: u64 = 500;
/// How many rendered messages stay servable; older URLs stop working.
const MAX_RENDERED: usize = 32;
/// What one add-on may keep in its storage.
const MAX_KEYS: u64 = 1000;
const MAX_STORED_BYTES: u64 = 1 << 20;
const MAX_KEY_LENGTH: usize = 200;
/// The largest attachment Dockpost downloads.
const MAX_ATTACHMENT: usize = 256 << 20;
/// How much larger than its content a server may say a file is: Graph counts some
/// hundred bytes of properties.
const SIZE_SLACK: u64 = 4096;

impl<T: Transport> Core<T> {
    /// Runs `method` for the add-on `manifest` describes, if its permissions allow it.
    pub async fn addon_call(
        &self,
        manifest: &Manifest,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        let needed = required_permission(method)?;
        if let Some(needed) = needed.filter(|p| !manifest.permissions.contains(p)) {
            return Err(Error::NotPermitted(format!(
                "{} needs the {} permission to call {method}",
                manifest.id.as_str(),
                needed.as_str()
            )));
        }
        match method {
            "mail.accounts" => {
                let accounts = self.accounts()?;
                let views = accounts
                    .into_iter()
                    .filter(|a| a.uses("mail.store"))
                    .map(|a| {
                        let identity = self.identity(&a.id)?;
                        Ok(AccountView {
                            sender_name: identity.name,
                            signature: identity.signature,
                            first_sync: self.first_sync(&a.id)?,
                            id: a.id.0,
                            name: a.name,
                            server: a.server,
                        })
                    });
                to_json(views.collect::<Result<Vec<_>, Error>>()?.into_iter())
            }
            "mail.mailboxes" => {
                let params: AccountParams = parse(method, params)?;
                let id = self.account(&AccountId(params.account))?.id;
                to_json(
                    self.cache()
                        .mailboxes(&id)?
                        .into_iter()
                        .map(MailboxView::from),
                )
            }
            "mail.emails" => {
                let params: EmailsParams = parse(method, params)?;
                let id = self.account(&AccountId(params.account))?.id;
                let (mailbox, offset) = (&params.mailbox, params.offset);
                let limit = params.limit.min(MAX_PAGE);
                let cache = self.cache();
                let emails = if params.conversations {
                    cache.conversations_in_mailbox(&id, mailbox, offset, limit)?
                } else {
                    cache.emails_in_mailbox(&id, mailbox, offset, limit)?
                };
                to_json(emails.into_iter().map(EmailView::from))
            }
            "mail.sync" => {
                // The app restarts the accounts' watchers, which sync at once and report as usual.
                let params: SyncParams = parse(method, params)?;
                match params.account {
                    Some(id) => to_json(std::iter::once(self.account(&AccountId(id))?.id.0)),
                    None => to_json(
                        self.accounts()?
                            .into_iter()
                            .filter(|a| a.uses("mail.store"))
                            .map(|a| a.id.0),
                    ),
                }
            }
            "mail.message" => {
                let params: MessageParams = parse(method, params)?;
                let message = self
                    .message(
                        &AccountId(params.account),
                        &params.email,
                        params.load_remote,
                    )
                    .await?;
                Ok(message.map_or(Value::Null, |(token, page)| {
                    serde_json::json!({
                        "url": format!("{}/{token}", render::message_origin()),
                        "remoteBlocked": page.remote_blocked,
                        "remoteAllowed": page.remote_allowed,
                    })
                }))
            }
            "mail.content" => {
                let params: EmailParams = parse(method, params)?;
                let mut provider = self.start(&AccountId(params.account)).await?;
                let body = provider.body(&params.email).await?;
                Ok(body.map_or(Value::Null, |body| {
                    serde_json::json!({
                        "html": body.html.as_deref().map(render::outgoing),
                        "text": body.text,
                    })
                }))
            }
            "mail.recipients" => {
                let params: EmailParams = parse(method, params)?;
                let mut provider = self.start(&AccountId(params.account)).await?;
                let recipients = provider.recipients(&params.email).await?;
                Ok(recipients.map_or(Value::Null, |r| {
                    serde_json::json!({
                        "to": address_views(r.to),
                        "cc": address_views(r.cc),
                        "bcc": address_views(r.bcc),
                        "replyTo": address_views(r.reply_to),
                    })
                }))
            }
            "mail.canUnsubscribe" => {
                let params: EmailParams = parse(method, params)?;
                self.can_unsubscribe(&AccountId(params.account), &params.email)
                    .await
            }
            // The app opens a page it names; see `addon_call` there.
            "mail.unsubscribe" => {
                let params: EmailParams = parse(method, params)?;
                self.unsubscribe(&AccountId(params.account), &params.email)
                    .await
            }
            "mail.remove" => {
                let params: EmailParams = parse(method, params)?;
                self.queue_removal(&AccountId(params.account), &params.email)
                    .await?;
                Ok(Value::Null)
            }
            "mail.attachments" => {
                let params: EmailParams = parse(method, params)?;
                let attachments = self
                    .attachments(&AccountId(params.account), &params.email)
                    .await?;
                to_json(attachments.into_iter().map(|a| {
                    serde_json::json!({
                        "id": a.id,
                        "name": a.name,
                        "type": a.media_type,
                        "size": a.size,
                    })
                }))
            }
            "mail.saveAttachment" => {
                let params: AttachmentParams = parse(method, params)?;
                let path = self
                    .save_attachment(
                        &AccountId(params.account),
                        &params.email,
                        &params.attachment,
                    )
                    .await?;
                Ok(serde_json::json!({ "path": path }))
            }
            "mail.update" => {
                let params: UpdateParams = parse(method, params)?;
                let update = EmailUpdate {
                    mailboxes: params.mailboxes,
                    seen: params.seen,
                    flagged: params.flagged,
                };
                self.queue_update(&AccountId(params.account), &params.email, update)
                    .await?;
                Ok(Value::Null)
            }
            "mail.drafts" => {
                let params: AccountParams = parse(method, params)?;
                let id = AccountId(params.account);
                let cache = self.cache();
                let drafts = cache.drafts(&id)?.into_iter().map(|d| {
                    Ok(serde_json::json!({
                        "id": d.id,
                        "message": serde_json::from_str::<Value>(&d.message).unwrap_or(Value::Null),
                        "saved": d.saved,
                        "remoteId": d.remote_id,
                        "files": file_views(cache.files(Holder::Draft(&id, &d.id))?),
                    }))
                });
                to_json(drafts.collect::<Result<Vec<_>, Error>>()?.into_iter())
            }
            "mail.people" => {
                let PeopleParams { query } = parse(method, params)?;
                let words: Vec<&str> = query.split_whitespace().collect();
                let accounts: Vec<AccountId> = (self.accounts()?.into_iter())
                    .filter(|a| a.uses("mail.store"))
                    .map(|a| a.id)
                    .collect();
                let people = self.cache().people(&words, &accounts, 8)?;
                Ok(people
                    .into_iter()
                    .map(|(name, email)| serde_json::json!({ "name": name, "email": email }))
                    .collect())
            }
            "mail.attach" => {
                let params: AttachParams = parse(method, params)?;
                let id = AccountId(params.account);
                match params.from {
                    // The app has the paths: it calls `attach_files`, then asks again.
                    Source::Word(Word::Dialog | Word::Drop) => {
                        self.may_attach(&id, &params.draft)?;
                    }
                    Source::Draft(from) => self.hand_over_files(
                        (&AccountId(from.account), &from.draft),
                        (&id, &params.draft),
                    )?,
                    Source::Email(from) => {
                        self.attach_from_email(
                            (&AccountId(from.account), &from.email),
                            (&id, &params.draft),
                        )
                        .await?;
                    }
                    Source::File(file) => {
                        let content = base64::engine::general_purpose::STANDARD
                            .decode(&file.content)
                            .map_err(|e| Error::InvalidParams(format!("{method}: {e}")))?;
                        let held = size(&self.may_attach(&id, &params.draft)?);
                        fits(held + content.len() as u64)?;
                        let name = file_name(Some(&file.name));
                        let media_type = mime_guess::from_path(&name).first_or_octet_stream();
                        self.cache().add_file(
                            &id,
                            &params.draft,
                            &name,
                            media_type.as_ref(),
                            &content,
                        )?;
                    }
                }
                Ok(file_views(self.draft_files(&id, &params.draft)?))
            }
            "mail.detach" => {
                let params: DetachParams = parse(method, params)?;
                let id = AccountId(params.account);
                self.cache().remove_file(&id, &params.draft, params.file)?;
                Ok(file_views(self.draft_files(&id, &params.draft)?))
            }
            "mail.saveDraft" => {
                let params: DraftParams = parse(method, params)?;
                let id = self
                    .save_draft(&AccountId(params.account), params.draft, params.message)
                    .await?;
                Ok(serde_json::json!({ "id": id }))
            }
            "mail.discardDraft" => {
                let params: DraftRef = parse(method, params)?;
                self.discard_draft(&AccountId(params.account), &params.draft)
                    .await?;
                Ok(Value::Null)
            }
            "mail.send" => {
                let params: SendParams = parse(method, params)?;
                let send_at = params
                    .send_at
                    .map(|at| at.parse())
                    .transpose()
                    .map_err(|e| Error::InvalidParams(format!("{method}: sendAt: {e}")))?;
                let entry = self
                    .send_draft(&AccountId(params.account), &params.draft, send_at)
                    .await?;
                Ok(serde_json::json!({ "queued": entry.is_some(), "id": entry }))
            }
            "mail.outbox" => {
                let params: AccountParams = parse(method, params)?;
                to_json(self.outbox(&AccountId(params.account))?.into_iter())
            }
            "mail.retrySend" | "mail.editSend" => {
                let params: OutboxRef = parse(method, params)?;
                let edit = method == "mail.editSend";
                let draft = self
                    .resolve(&AccountId(params.account), params.id, edit)
                    .await?;
                Ok(draft.map_or(Value::Null, |id| serde_json::json!({ "id": id })))
            }
            "storage.get" => {
                let params: KeyParams = parse(method, params)?;
                let value = self
                    .cache()
                    .addon_value(manifest.id.as_str(), &params.key)?;
                Ok(value
                    .map(|v| serde_json::from_str(&v).expect("stored values are JSON"))
                    .unwrap_or(Value::Null))
            }
            "storage.set" => {
                let params: SetParams = parse(method, params)?;
                self.store(manifest.id.as_str(), &params.key, &params.value)?;
                Ok(Value::Null)
            }
            "mail.allowRemoteContent" => {
                let params: EmailParams = parse(method, params)?;
                let id = AccountId(params.account);
                let sender = self.sender(&id, &params.email)?.ok_or_else(|| {
                    Error::InvalidParams(format!("{method}: the email has no known sender"))
                })?;
                self.cache().allow_remote_content(&id, &sender)?;
                Ok(Value::Null)
            }
            calendar if calendar.starts_with("calendar.") => {
                self.calendar_call(method, params).await
            }
            tasks if tasks.starts_with("tasks.") => self.tasks_call(method, params).await,
            _ => Err(Error::UnknownMethod(method.to_owned())),
        }
    }

    /// The rendered message a `mail.message` URL names, for the app to serve.
    pub fn rendered(&self, token: &str) -> Option<Rendered> {
        let pages = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        pages
            .iter()
            .find(|(t, _)| t == token)
            .map(|(_, page)| page.clone())
    }

    async fn message(
        &self,
        id: &AccountId,
        email: &str,
        load_remote: bool,
    ) -> Result<Option<(String, Rendered)>, Error> {
        let remote_allowed = load_remote
            || match self.sender(id, email)? {
                Some(sender) => self.cache().remote_content_allowed(id, &sender)?,
                None => false,
            };
        let mut provider = self.start(id).await?;
        let Some(body) = provider.body(email).await? else {
            return Ok(None);
        };
        let page = render::message(body.html.as_deref(), body.text.as_deref(), remote_allowed);
        let token = oauth::random_token()?;
        let mut pages = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        if pages.len() == MAX_RENDERED {
            pages.pop_front();
        }
        pages.push_back((token.clone(), page.clone()));
        Ok(Some((token, page)))
    }

    async fn attachments(&self, id: &AccountId, email: &str) -> Result<Vec<Attachment>, Error> {
        let mut provider = self.start(id).await?;
        provider.attachments(email).await
    }

    /// An instance of the provider that serves the account.
    pub(crate) async fn start(&self, id: &AccountId) -> Result<Instance<T>, Error> {
        let account = self.account(id)?;
        let provider = self.provider(&account.provider)?;
        provider.start(self.http.clone(), &account).await
    }

    /// Copies an email's attachments into a draft: all of them, or none.
    async fn attach_from_email(
        &self,
        (from, email): (&AccountId, &str),
        (id, draft): (&AccountId, &str),
    ) -> Result<(), Error> {
        let held = size(&self.may_attach(id, draft)?);
        let mut provider = self.start(from).await?;
        let attachments = provider.attachments(email).await?;
        fits(
            attachments
                .iter()
                .fold(held, |sum, a| sum.saturating_add(a.size)),
        )?;
        let mut files = Vec::new();
        for attachment in &attachments {
            files.push(self.download(&mut provider, attachment).await?);
        }
        // Again, with the sizes they turned out to have, and the draft as it is by now.
        let held = size(&self.may_attach(id, draft)?);
        fits(files.iter().fold(held, |sum, f| sum + f.len() as u64))?;
        let cache = self.cache();
        for (attachment, content) in attachments.iter().zip(&files) {
            let name = file_name(attachment.name.as_deref());
            cache.add_file(id, draft, &name, &attachment.media_type, content)?;
        }
        Ok(())
    }

    /// Downloads one attachment into the downloads folder, under a name no other file has
    /// there, and returns its path.
    async fn save_attachment(
        &self,
        id: &AccountId,
        email: &str,
        attachment: &str,
    ) -> Result<PathBuf, Error> {
        let dir = self.downloads.clone().ok_or_else(|| {
            Error::NotPermitted("this Dockpost has no downloads folder".to_owned())
        })?;
        let mut provider = self.start(id).await?;
        let found = provider
            .attachments(email)
            .await?
            .into_iter()
            .find(|a| a.id == attachment)
            .ok_or_else(|| {
                Error::InvalidParams(format!("mail.saveAttachment: no attachment {attachment}"))
            })?;
        let bytes = self.download(&mut provider, &found).await?;
        std::fs::create_dir_all(&dir).map_err(|e| Error::Addon(e.to_string()))?;
        save_new(&dir, &file_name(found.name.as_deref()), &bytes)
            .map_err(|e| Error::Addon(format!("cannot save the attachment: {e}")))
    }

    async fn download(
        &self,
        provider: &mut Instance<T>,
        found: &Attachment,
    ) -> Result<Vec<u8>, Error> {
        let url = Url::parse(&found.url).map_err(|_| Error::InvalidServer(found.url.clone()))?;
        let mut attempts = 0;
        loop {
            let request = HttpRequest {
                method: Method::Get,
                authorization: provider.authorization(&url)?,
                url: url.clone(),
                headers: Vec::new(),
                body: None,
            };
            let (status, bytes) = self.http.fetch(request, MAX_ATTACHMENT).await?;
            if status != 200 {
                return Err(Error::HttpStatus(status));
            }
            // Graph can break off a file it began with status 200 and append its error.
            // ponytail: a cut within the last SIZE_SLACK bytes goes unnoticed; exact sizes
            // from every provider would close that.
            if bytes.len() as u64 + SIZE_SLACK >= found.size {
                return Ok(bytes);
            }
            attempts += 1;
            if attempts == 3 {
                return Err(Error::Unreachable(
                    "the server sent only a part of the file".to_owned(),
                ));
            }
        }
    }

    /// Keeps `value` under the add-on's `key`; `null` removes it.
    fn store(&self, addon: &str, key: &str, value: &Value) -> Result<(), Error> {
        let invalid = |reason: String| Err(Error::InvalidParams(format!("storage.set: {reason}")));
        if key.is_empty() || key.len() > MAX_KEY_LENGTH {
            return invalid(format!("a key has 1 to {MAX_KEY_LENGTH} bytes"));
        }
        let cache = self.cache();
        if value.is_null() {
            return Ok(cache.set_addon_value(addon, key, None)?);
        }
        let json = value.to_string();
        let old = cache.addon_value(addon, key)?;
        let (keys, bytes) = cache.addon_usage(addon)?;
        let keys = keys + u64::from(old.is_none());
        let bytes = bytes - old.map_or(0, |v| v.len() as u64) + json.len() as u64;
        if keys > MAX_KEYS || bytes > MAX_STORED_BYTES {
            return invalid(format!(
                "an add-on stores at most {MAX_KEYS} keys and {} KiB",
                MAX_STORED_BYTES >> 10
            ));
        }
        Ok(cache.set_addon_value(addon, key, Some(&json))?)
    }

    fn sender(&self, id: &AccountId, email: &str) -> Result<Option<String>, Error> {
        let email = self.cache().email(id, email)?;
        Ok(email
            .and_then(|e| e.from.into_iter().next())
            .map(|a| a.email))
    }
}

/// A file name from the one the sender gave: no folders, nothing hidden, never empty.
fn file_name(name: Option<&str>) -> String {
    let name = name.unwrap_or_default();
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !r#":*?"<>|"#.contains(*c))
        .collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() {
        "attachment".to_owned()
    } else {
        name.to_owned()
    }
}

/// Writes `bytes` to `dir/name`, or to `name (2)`, `name (3)` … if that is taken.
fn save_new(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    for n in 1.. {
        let path = match n {
            1 => dir.join(name),
            n => dir.join(format!("{stem} ({n}){extension}")),
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the loop returns")
}

/// The permission `method` needs: none for an add-on's own storage.
fn required_permission(method: &str) -> Result<Option<Permission>, Error> {
    Ok(match method {
        "mail.accounts"
        | "mail.people"
        | "mail.mailboxes"
        | "mail.emails"
        | "mail.message"
        | "mail.content"
        | "mail.recipients"
        | "mail.canUnsubscribe"
        | "mail.attachments"
        | "mail.saveAttachment"
        | "mail.drafts"
        | "mail.outbox"
        | "mail.sync" => Some(Permission::MailRead),
        "mail.update"
        | "mail.remove"
        | "mail.allowRemoteContent"
        | "mail.saveDraft"
        | "mail.discardDraft"
        | "mail.attach"
        | "mail.detach"
        | "mail.editSend" => Some(Permission::MailWrite),
        // Unsubscribing tells the sender that the address is read, much like an answer.
        "mail.send" | "mail.retrySend" | "mail.unsubscribe" => Some(Permission::MailSend),
        "calendar.calendars" | "calendar.events" => Some(Permission::CalendarRead),
        "calendar.create" | "calendar.update" | "calendar.remove" => {
            Some(Permission::CalendarWrite)
        }
        "tasks.lists" | "tasks.tasks" => Some(Permission::TasksRead),
        "tasks.create" | "tasks.update" | "tasks.remove" => Some(Permission::TasksWrite),
        "storage.get" | "storage.set" => None,
        _ => return Err(Error::UnknownMethod(method.to_owned())),
    })
}

/// A draft's files as views see them: what they are, not where they came from.
fn file_views(files: Vec<DraftFile>) -> Value {
    files
        .into_iter()
        .map(|f| {
            serde_json::json!({ "id": f.id, "name": f.name, "type": f.media_type, "size": f.size })
        })
        .collect()
}

fn parse<P: for<'de> Deserialize<'de>>(method: &str, params: Value) -> Result<P, Error> {
    serde_json::from_value(params).map_err(|e| Error::InvalidParams(format!("{method}: {e}")))
}

fn to_json<V: Serialize>(views: impl Iterator<Item = V>) -> Result<Value, Error> {
    Ok(serde_json::to_value(views.collect::<Vec<_>>()).expect("views always serialize"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountParams {
    account: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailParams {
    account: String,
    email: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentParams {
    account: String,
    email: String,
    attachment: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncParams {
    #[serde(default)]
    account: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MessageParams {
    account: String,
    email: String,
    /// Loads remote images in this one rendering, without trusting the sender.
    #[serde(default)]
    load_remote: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftParams {
    account: String,
    #[serde(default)]
    draft: Option<String>,
    message: Message,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachParams {
    account: String,
    draft: String,
    from: Source,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PeopleParams {
    query: String,
}

/// Where attached files come from.
#[derive(Deserialize)]
#[serde(untagged)]
enum Source {
    Word(Word),
    Draft(DraftRef),
    Email(EmailParams),
    File(DroppedFile),
}

/// A file the user dropped on the view, `content` in base64.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DroppedFile {
    name: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Word {
    Dialog,
    Drop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetachParams {
    account: String,
    draft: String,
    file: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftRef {
    account: String,
    draft: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SendParams {
    account: String,
    draft: String,
    /// RFC 3339; the message waits in the outbox until then.
    #[serde(default)]
    send_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutboxRef {
    account: String,
    id: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyParams {
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetParams {
    key: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateParams {
    account: String,
    email: String,
    mailboxes: Option<Vec<String>>,
    seen: Option<bool>,
    flagged: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailsParams {
    account: String,
    mailbox: String,
    #[serde(default)]
    offset: u64,
    #[serde(default = "default_page")]
    limit: u64,
    /// Pages through conversations instead of emails.
    #[serde(default)]
    conversations: bool,
}

fn default_page() -> u64 {
    50
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountView {
    id: String,
    name: String,
    server: String,
    first_sync: bool,
    sender_name: String,
    signature: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MailboxView {
    id: String,
    name: String,
    parent: Option<String>,
    role: Option<String>,
    sort_order: u32,
    total: u64,
    unread: u64,
}

impl From<Mailbox> for MailboxView {
    fn from(m: Mailbox) -> Self {
        Self {
            id: m.remote_id,
            name: m.name,
            parent: m.parent,
            role: m.role.map(|r| format!("{r:?}").to_lowercase()),
            sort_order: m.sort_order,
            total: m.total,
            unread: m.unread,
        }
    }
}

#[derive(Serialize)]
struct AddressView {
    name: Option<String>,
    email: String,
}

impl From<Address> for AddressView {
    fn from(a: Address) -> Self {
        Self {
            name: a.name,
            email: a.email,
        }
    }
}

fn address_views(addresses: Vec<store::Address>) -> Vec<AddressView> {
    addresses
        .into_iter()
        .map(|a| AddressView {
            name: a.name,
            email: a.email,
        })
        .collect()
}

#[derive(Serialize)]
struct FlagsView {
    seen: bool,
    flagged: bool,
    answered: bool,
    draft: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EmailView {
    id: String,
    thread: String,
    mailboxes: Vec<String>,
    flags: FlagsView,
    from: Vec<AddressView>,
    to: Vec<AddressView>,
    subject: String,
    /// RFC 3339.
    received_at: String,
    preview: String,
    size: u64,
    has_attachment: bool,
}

impl From<Email> for EmailView {
    fn from(e: Email) -> Self {
        Self {
            id: e.remote_id,
            thread: e.thread,
            mailboxes: e.mailboxes,
            flags: FlagsView {
                seen: e.flags.seen,
                flagged: e.flags.flagged,
                answered: e.flags.answered,
                draft: e.flags.draft,
            },
            from: e.from.into_iter().map(AddressView::from).collect(),
            to: e.to.into_iter().map(AddressView::from).collect(),
            subject: e.subject,
            received_at: e.received_at.to_string(),
            preview: e.preview,
            size: e.size,
            has_attachment: e.has_attachment,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn a_file_name_cannot_leave_the_downloads_folder_or_hide() {
        assert_eq!(file_name(Some("../../.bashrc")), "bashrc");
        assert_eq!(file_name(Some("C:\\Users\\x\\run.bat")), "run.bat");
        assert_eq!(file_name(Some("a<b>:c?.txt")), "abc.txt");
        assert_eq!(file_name(Some("  ")), "attachment");
        assert_eq!(file_name(None), "attachment");
    }
}
