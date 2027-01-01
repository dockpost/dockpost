//! The core functions add-on views may call through the SDK. Every call is
//! checked against the permissions in the calling add-on's manifest.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use base64::Engine as _;
use dockpost_addon::{Manifest, Permission};
use dockpost_cache::{Cache, DraftFile, Holder};
use dockpost_model::{AccountId, Address, Email, Mailbox};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::OnceCell;
use url::Url;

use crate::addons::source::Location;
use crate::addons::{Attachment, EmailUpdate, Image, Instance, store};
use crate::folders::RuleView;
use crate::http::{HttpRequest, Method, Transport};
use crate::invitations::Action;
use crate::outbox::{Message, fits, size};
use crate::render::{self, Rendered};
use crate::snooze::snoozed_folder;
use crate::{Core, Error, oauth};

/// The most emails one `mail.emails` call returns.
const MAX_PAGE: u64 = 500;
/// How many people `mail.people` suggests.
const MAX_PEOPLE: u64 = 8;
/// How many rendered messages stay servable; older URLs stop working.
const MAX_RENDERED: usize = 32;
/// What one add-on may keep in its storage.
const MAX_KEYS: u64 = 1000;
const MAX_STORED_BYTES: u64 = 1 << 20;
const MAX_KEY_LENGTH: usize = 200;
/// The largest attachment Dockpost downloads.
const MAX_ATTACHMENT: usize = 256 << 20;
/// How much of a message's source a view shows; the saved file has all of it.
const MAX_SOURCE: usize = 1 << 20;
/// The largest image shown inside a message.
const MAX_IMAGE: usize = 20 << 20;
/// How much larger than its content a server may say a file is: Graph counts some
/// hundred bytes of properties.
const SIZE_SLACK: u64 = 4096;

/// A rendered message, for the app to serve under its unguessable token.
#[derive(Clone)]
pub(crate) struct Page {
    token: String,
    rendered: Rendered,
    account: AccountId,
    email: String,
    /// The images inside it, asked for with the first one shown.
    images: Arc<OnceCell<Vec<Image>>>,
}

impl<T: Transport> Core<T> {
    /// Runs `method` for the add-on `manifest` describes, if its permissions allow it.
    pub async fn addon_call(
        &self,
        manifest: &Manifest,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        // Whom a guest list reaches is the add-on's choice, which takes a permission of its own.
        let invites = matches!(method, "calendar.create" | "calendar.update")
            && (params["event"]["guests"].as_array()).is_some_and(|guests| !guests.is_empty());
        if invites && !manifest.permissions.contains(&Permission::CalendarInvite) {
            return Err(Error::NotPermitted(format!(
                "{} needs the calendar:invite permission to invite guests",
                manifest.id.as_str()
            )));
        }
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
                            features: self.features(&a.provider),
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
                let folders = self.cache().mailboxes(&id)?;
                let snoozed = snoozed_folder(&folders).map(str::to_owned);
                to_json(folders.into_iter().map(|folder| {
                    let role = (snoozed.as_ref() == Some(&folder.remote_id)).then_some("snoozed");
                    let mut view = MailboxView::from(folder);
                    view.role = view.role.or(role.map(str::to_owned));
                    view
                }))
            }
            "mail.createFolder" => {
                let params: CreateFolderParams = parse(method, params)?;
                let id = self
                    .create_folder(&AccountId(params.account), &params.name, params.parent)
                    .await?;
                Ok(serde_json::json!({ "id": id }))
            }
            "mail.updateFolder" => {
                let params: UpdateFolderParams = parse(method, params)?;
                let (name, parent) = (params.name.as_deref(), params.parent);
                self.update_folder(&AccountId(params.account), &params.mailbox, name, parent)
                    .await?;
                Ok(Value::Null)
            }
            "mail.removeFolder" => {
                let params: FolderParams = parse(method, params)?;
                let gone = self
                    .remove_folder(&AccountId(params.account), &params.mailbox)
                    .await?;
                Ok(serde_json::json!({ "gone": gone }))
            }
            "mail.rules" => {
                let params: AccountParams = parse(method, params)?;
                let rules = self.rules(&AccountId(params.account)).await?;
                Ok(serde_json::to_value(rules).expect("views always serialize"))
            }
            "mail.saveRule" => {
                let params: SaveRuleParams = parse(method, params)?;
                self.save_rule(&AccountId(params.account), params.rule)
                    .await?;
                Ok(Value::Null)
            }
            "mail.removeRule" => {
                let params: RuleParams = parse(method, params)?;
                let mut provider = self.start(&AccountId(params.account)).await?;
                provider.remove_rule(&params.id).await?;
                Ok(Value::Null)
            }
            // The app opens the page in a window of its own and prints it.
            "mail.print" => {
                let params: PrintParams = parse(method, params)?;
                let head = render::Head {
                    title: &params.title,
                    lines: &params.lines,
                };
                let id = AccountId(params.account);
                let message = self
                    .message(&id, &params.email, params.load_remote, false, Some(&head))
                    .await?;
                let (token, _) = message
                    .ok_or_else(|| Error::InvalidParams(format!("{method}: no such email")))?;
                Ok(serde_json::json!({
                    "url": format!("{}/{token}", render::message_origin()),
                }))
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
                let views = emails.into_iter().map(|e| EmailView::of(e, &cache));
                to_json(views.collect::<Result<Vec<_>, _>>()?.into_iter())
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
                        params.dark,
                        None,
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
                let body = self.body(&AccountId(params.account), &params.email).await?;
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
                let (attachments, shown) = self
                    .attachments(&AccountId(params.account), &params.email)
                    .await?;
                to_json(attachments.into_iter().map(|a| {
                    serde_json::json!({
                        "id": a.id,
                        "name": a.name,
                        "type": a.media_type,
                        "size": a.size,
                        "embedded": shown.contains(&a.id),
                        "opens": self.opened.is_some() && opens(&file_name(a.name.as_deref())),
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
            "mail.invitation" => {
                let params: InvitationParams = parse(method, params)?;
                let id = AccountId(params.account);
                self.invitation(&id, &params.email, params.answers).await
            }
            "mail.answerInvitation" => {
                let params: AnswerParams = parse(method, params)?;
                let id = AccountId(params.account);
                self.answer_invitation(&id, &params.email, params.answer)
                    .await
            }
            "mail.source" => {
                let params: EmailParams = parse(method, params)?;
                let id = AccountId(params.account);
                let source = self.source(&id, &params.email).await?;
                Ok(source.map_or(Value::Null, |bytes| {
                    let shown = &bytes[..bytes.len().min(MAX_SOURCE)];
                    serde_json::json!({
                        "text": String::from_utf8_lossy(shown),
                        "complete": shown.len() == bytes.len(),
                    })
                }))
            }
            "mail.saveMessage" => {
                let params: EmailParams = parse(method, params)?;
                let id = AccountId(params.account);
                let path = self.save_message(&id, &params.email).await?;
                Ok(serde_json::json!({ "path": path }))
            }
            "mail.openAttachment" => {
                let params: AttachmentParams = parse(method, params)?;
                let path = self
                    .copy_to_open(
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
            "mail.mark" => {
                let params: MarkParams = parse(method, params)?;
                self.queue_marks(
                    &AccountId(params.account),
                    params.emails,
                    params.seen,
                    params.flagged,
                )
                .await?;
                Ok(Value::Null)
            }
            "mail.move" => {
                let params: MoveParams = parse(method, params)?;
                let id = AccountId(params.account);
                self.queue_moves(&id, params.emails, params.from.as_deref(), &params.to)
                    .await?;
                Ok(Value::Null)
            }
            "mail.snooze" => {
                let params: SnoozeParams = parse(method, params)?;
                let until = (params.until.parse())
                    .map_err(|e| Error::InvalidParams(format!("{method}: until: {e}")))?;
                self.snooze(&AccountId(params.account), &params.emails, until)
                    .await?;
                Ok(Value::Null)
            }
            "mail.unsnooze" => {
                let params: UnsnoozeParams = parse(method, params)?;
                self.unsnooze(&AccountId(params.account), &params.emails)
                    .await?;
                Ok(Value::Null)
            }
            // The app looks for the others in the background.
            "mail.newsletters" => self.newsletters(),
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
                let mut people = Vec::new();
                // Contacts tell more than the mail an add-on may see anyway.
                if manifest.permissions.contains(&Permission::ContactsRead) {
                    let books = self.contact_accounts()?.into_iter().map(|a| a.id);
                    let books: Vec<AccountId> = books.collect();
                    people = self
                        .cache()
                        .people_in_contacts(&words, &books, MAX_PEOPLE)?;
                }
                for found in self.cache().people(&words, &accounts, MAX_PEOPLE)? {
                    if !people.iter().any(|(_, a)| a.eq_ignore_ascii_case(&found.1)) {
                        people.push(found);
                    }
                }
                people.truncate(MAX_PEOPLE as usize);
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
            "mail.editDraft" => {
                let params: EmailParams = parse(method, params)?;
                let id = self
                    .edit_draft(&AccountId(params.account), &params.email)
                    .await?;
                Ok(serde_json::json!({ "id": id }))
            }
            "mail.saveDraft" => {
                let params: DraftParams = parse(method, params)?;
                let id = self
                    .save_draft(&AccountId(params.account), params.draft, params.message)
                    .await?;
                Ok(serde_json::json!({ "id": id }))
            }
            "mail.discardDraft" => {
                let params: DiscardParams = parse(method, params)?;
                let id = AccountId(params.account);
                if params.keep_on_server {
                    self.let_go_of_draft(&id, &params.draft)?;
                } else {
                    self.discard_draft(&id, &params.draft).await?;
                }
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
            contacts if contacts.starts_with("contacts.") => {
                self.contacts_call(method, params).await
            }
            _ => Err(Error::UnknownMethod(method.to_owned())),
        }
    }

    /// An email as views get it, such as for their `show` event.
    pub fn email_view(&self, id: &AccountId, email: &str) -> Result<Option<Value>, Error> {
        let cache = self.cache();
        let view = |e| {
            let view = EmailView::of(e, &cache)?;
            Ok(serde_json::to_value(view).expect("views always serialize"))
        };
        cache.email(id, email)?.map(view).transpose()
    }

    /// The rendered message a `mail.message` URL names, for the app to serve.
    pub fn rendered(&self, token: &str) -> Option<Rendered> {
        self.page(token).map(|page| page.rendered)
    }

    fn page(&self, token: &str) -> Option<Page> {
        let pages = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        pages.iter().find(|page| page.token == token).cloned()
    }

    /// An image inside the message rendered as `token`: its type and its bytes.
    pub async fn embedded_image(
        &self,
        token: &str,
        content_id: &str,
    ) -> Result<Option<(String, Vec<u8>)>, Error> {
        let Some(page) = self.page(token) else {
            return Ok(None);
        };
        let mut provider = self.start(&page.account).await?;
        let images = page
            .images
            .get_or_try_init(|| provider.images(&page.email))
            .await?;
        let found = images
            .iter()
            .find(|i| i.content_id == content_id && i.file.media_type.starts_with("image/"));
        let Some(Image { file, .. }) = found else {
            return Ok(None);
        };
        let bytes = self
            .download(&mut provider, &page.email, file, MAX_IMAGE)
            .await?;
        Ok(Some((file.media_type.clone(), bytes)))
    }

    async fn message(
        &self,
        id: &AccountId,
        email: &str,
        load_remote: bool,
        dark: bool,
        head: Option<&render::Head<'_>>,
    ) -> Result<Option<(String, Rendered)>, Error> {
        let remote_allowed = load_remote
            || match self.sender(id, email)? {
                Some(sender) => self.cache().remote_content_allowed(id, &sender)?,
                None => false,
            };
        let Some(body) = self.body(id, email).await? else {
            return Ok(None);
        };
        let token = oauth::random_token()?;
        let (html, text) = (body.html.as_deref(), body.text.as_deref());
        let rendered = render::message(&token, head, html, text, remote_allowed, dark);
        let mut pages = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        if pages.len() == MAX_RENDERED {
            pages.pop_front();
        }
        pages.push_back(Page {
            token: token.clone(),
            rendered: rendered.clone(),
            account: id.clone(),
            email: email.to_owned(),
            images: Arc::default(),
        });
        Ok(Some((token, rendered)))
    }

    /// An email's attachments, and the IDs of those its text shows.
    async fn attachments(
        &self,
        id: &AccountId,
        email: &str,
    ) -> Result<(Vec<Attachment>, Vec<String>), Error> {
        let mut provider = self.start(id).await?;
        let attachments = provider.attachments(email).await?;
        if attachments.is_empty() {
            return Ok((attachments, Vec::new()));
        }
        // For the search by a file's name. The email may be gone from the device by now.
        let known: Vec<_> = (attachments.iter())
            .map(|a| dockpost_model::Attachment {
                remote_id: a.id.clone(),
                name: a.name.clone(),
                media_type: a.media_type.clone(),
                size: a.size,
                inline: false,
            })
            .collect();
        let _ = self.cache().set_attachments(id, email, &known);
        let html = self.body(id, email).await?.and_then(|body| body.html);
        let shown = html.as_deref().map(render::embedded).unwrap_or_default();
        if shown.is_empty() {
            return Ok((attachments, Vec::new()));
        }
        let images = provider.images(email).await?;
        let shown = images
            .into_iter()
            .filter(|i| shown.contains(&i.content_id) && i.file.media_type.starts_with("image/"))
            .map(|i| i.file.id)
            .collect();
        Ok((attachments, shown))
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
        let files = self.files_of(&mut provider, email, held).await?;
        // Again, with the draft as it is by now.
        let held = size(&self.may_attach(id, draft)?);
        fits(
            files
                .iter()
                .fold(held, |sum, f| sum + f.content.len() as u64),
        )?;
        let cache = self.cache();
        for file in &files {
            cache.add_file(id, draft, &file.name, &file.media_type, &file.content)?;
        }
        Ok(())
    }

    /// Downloads the files of an email, images inside its text included, for a draft that
    /// holds `held` bytes already.
    pub(crate) async fn files_of(
        &self,
        provider: &mut Instance<T>,
        email: &str,
        held: u64,
    ) -> Result<Vec<Downloaded>, Error> {
        let mut attachments = provider.attachments(email).await?;
        for Image { file, .. } in provider.images(email).await? {
            if !attachments.iter().any(|a| a.id == file.id) {
                attachments.push(file);
            }
        }
        let sizes = attachments.iter().map(|a| a.size);
        fits(sizes.fold(held, u64::saturating_add))?;
        let mut files = Vec::new();
        let mut total = held;
        for attachment in attachments {
            let content = self
                .download(provider, email, &attachment, MAX_ATTACHMENT)
                .await?;
            // The size it turned out to have.
            total += content.len() as u64;
            fits(total)?;
            files.push(Downloaded {
                name: file_name(attachment.name.as_deref()),
                media_type: attachment.media_type,
                content,
            });
        }
        Ok(files)
    }

    /// The message as it was sent, with all its headers; none if the server no longer has it.
    async fn source(&self, id: &AccountId, email: &str) -> Result<Option<Vec<u8>>, Error> {
        let mut provider = self.start(id).await?;
        match provider.source(email).await? {
            None => Ok(None),
            Some(Location::Data(bytes)) => Ok(Some(bytes)),
            Some(Location::Url(url)) => {
                let file = Attachment {
                    id: String::new(),
                    name: None,
                    media_type: "message/rfc822".to_owned(),
                    size: 0,
                    url,
                };
                let bytes = self
                    .download(&mut provider, email, &file, MAX_ATTACHMENT)
                    .await?;
                Ok(Some(bytes))
            }
        }
    }

    /// Saves the message in the downloads folder, as a file other mail apps open.
    async fn save_message(&self, id: &AccountId, email: &str) -> Result<PathBuf, Error> {
        let dir = self.downloads()?;
        let subject = self.cache().email(id, email)?.map(|e| e.subject);
        let bytes = self
            .source(id, email)
            .await?
            .ok_or_else(|| Error::InvalidParams(format!("no email {email}")))?;
        let title = subject.unwrap_or_default().replace(['/', '\\'], "-");
        let title = Some(title.trim()).filter(|t| !t.is_empty());
        let name = file_name(title.or(Some("message")));
        // Not in the way of the ending, and short enough for every file system.
        let name: String = name.chars().take(60).collect();
        std::fs::create_dir_all(&dir).map_err(|e| Error::Addon(e.to_string()))?;
        save_new(
            &dir,
            &format!("{}.eml", name.trim_end_matches(['.', ' '])),
            &bytes,
        )
        .map_err(|e| Error::Addon(format!("cannot save the message: {e}")))
    }

    fn downloads(&self) -> Result<PathBuf, Error> {
        self.downloads
            .clone()
            .ok_or_else(|| Error::NotPermitted("this Dockpost has no downloads folder".to_owned()))
    }

    /// Downloads one attachment into the downloads folder, under a name no other file has
    /// there, and returns its path.
    async fn save_attachment(
        &self,
        id: &AccountId,
        email: &str,
        attachment: &str,
    ) -> Result<PathBuf, Error> {
        let dir = self.downloads()?;
        let (mut provider, found) = self.find_attachment(id, email, attachment).await?;
        let bytes = self
            .download(&mut provider, email, &found, MAX_ATTACHMENT)
            .await?;
        std::fs::create_dir_all(&dir).map_err(|e| Error::Addon(e.to_string()))?;
        save_new(&dir, &file_name(found.name.as_deref()), &bytes)
            .map_err(|e| Error::Addon(format!("cannot save the attachment: {e}")))
    }

    /// Downloads a copy of one attachment for another program to show, and returns its path.
    /// Only for types that show something and run nothing (ADR 22).
    async fn copy_to_open(
        &self,
        id: &AccountId,
        email: &str,
        attachment: &str,
    ) -> Result<PathBuf, Error> {
        let dir = self
            .opened
            .clone()
            .ok_or_else(|| Error::NotPermitted("this Dockpost opens no attachments".to_owned()))?;
        let (mut provider, found) = self.find_attachment(id, email, attachment).await?;
        let name = file_name(found.name.as_deref());
        if !opens(&name) {
            return Err(Error::NotPermitted(format!("{name} can only be saved")));
        }
        let bytes = self
            .download(&mut provider, email, &found, MAX_ATTACHMENT)
            .await?;
        private_dir(&dir)
            .and_then(|()| save_new(&dir, &name, &bytes))
            .and_then(|path| mark_as_foreign(&path).map(|()| path))
            .map_err(|e| Error::Addon(format!("cannot open the attachment: {e}")))
    }

    async fn find_attachment(
        &self,
        id: &AccountId,
        email: &str,
        attachment: &str,
    ) -> Result<(Instance<T>, Attachment), Error> {
        let mut provider = self.start(id).await?;
        let found = provider
            .attachments(email)
            .await?
            .into_iter()
            .find(|a| a.id == attachment)
            .ok_or_else(|| Error::InvalidParams(format!("no attachment {attachment}")))?;
        Ok((provider, found))
    }

    async fn download(
        &self,
        provider: &mut Instance<T>,
        email: &str,
        found: &Attachment,
        limit: usize,
    ) -> Result<Vec<u8>, Error> {
        if found.url.is_empty() {
            return provider.attachment_data(email, &found.id, limit).await;
        }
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
            let (status, bytes) = self.http.fetch(request, limit).await?;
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

/// A file of an email, on its way into a draft.
pub(crate) struct Downloaded {
    pub(crate) name: String,
    pub(crate) media_type: String,
    pub(crate) content: Vec<u8>,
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

/// Whether a click may open a file of this name: by its last extension, which is what the system
/// goes by, and never for one that can run something, such as a program, a script, a web page or
/// an Office file that is made for macros.
fn opens(name: &str) -> bool {
    const TYPES: &[&str] = &[
        "pdf", "txt", "md", "log", "csv", // text
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "avif", // images
        "docx", "xlsx", "pptx", "doc", "xls", "ppt", "odt", "ods", "odp", // documents
        "mp3", "m4a", "ogg", "wav", "flac", "mp4", "mov", "webm", "mkv", // sound and video
    ];
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| TYPES.contains(&extension.to_lowercase().as_str()))
}

/// Creates `dir` for this user only.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// Tells the program that opens a copy that it came from elsewhere, and keeps the user from
/// writing into it: it is gone after the next start.
fn mark_as_foreign(path: &Path) -> std::io::Result<()> {
    // What browsers do; Office then opens the file in its protected view, without macros.
    #[cfg(windows)]
    {
        let mut zone = path.as_os_str().to_owned();
        zone.push(":Zone.Identifier");
        std::fs::write(zone, "[ZoneTransfer]\r\nZoneId=3\r\n")?;
    }
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions)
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
        | "mail.openAttachment"
        | "mail.invitation"
        | "mail.source"
        | "mail.saveMessage"
        | "mail.newsletters"
        | "mail.drafts"
        | "mail.outbox"
        | "mail.rules"
        | "mail.print"
        | "mail.sync" => Some(Permission::MailRead),
        "mail.update"
        | "mail.mark"
        | "mail.move"
        | "mail.snooze"
        | "mail.unsnooze"
        | "mail.remove"
        | "mail.allowRemoteContent"
        | "mail.editDraft"
        | "mail.saveDraft"
        | "mail.discardDraft"
        | "mail.attach"
        | "mail.detach"
        | "mail.createFolder"
        | "mail.updateFolder"
        | "mail.removeFolder"
        | "mail.saveRule"
        | "mail.removeRule"
        | "mail.editSend" => Some(Permission::MailWrite),
        // Unsubscribing tells the sender that the address is read, much like an answer.
        "mail.send" | "mail.retrySend" | "mail.unsubscribe" | "mail.answerInvitation" => {
            Some(Permission::MailSend)
        }
        "calendar.calendars" | "calendar.events" => Some(Permission::CalendarRead),
        "calendar.create" | "calendar.update" | "calendar.remove" => {
            Some(Permission::CalendarWrite)
        }
        "tasks.lists" | "tasks.tasks" => Some(Permission::TasksRead),
        "tasks.create" | "tasks.update" | "tasks.remove" => Some(Permission::TasksWrite),
        "contacts.books" | "contacts.contacts" => Some(Permission::ContactsRead),
        "contacts.create" | "contacts.update" | "contacts.remove" => {
            Some(Permission::ContactsWrite)
        }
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
struct InvitationParams {
    account: String,
    email: String,
    /// Older views know invitations only.
    #[serde(default)]
    answers: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailParams {
    account: String,
    email: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerParams {
    account: String,
    email: String,
    answer: Action,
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
    /// On a dark page, unless it has colours of its own.
    #[serde(default)]
    dark: bool,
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
struct CreateFolderParams {
    account: String,
    name: String,
    #[serde(default)]
    parent: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateFolderParams {
    account: String,
    mailbox: String,
    #[serde(default)]
    name: Option<String>,
    /// Null moves it to the top; missing leaves it where it is.
    #[serde(default, deserialize_with = "given")]
    parent: Option<Option<String>>,
}

fn given<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderParams {
    account: String,
    mailbox: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRuleParams {
    account: String,
    rule: RuleView,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleParams {
    account: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PrintParams {
    account: String,
    email: String,
    title: String,
    /// Such as who it is from and when it came, in the user's language.
    lines: Vec<String>,
    #[serde(default)]
    load_remote: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DiscardParams {
    account: String,
    draft: String,
    /// Forgets only what this device holds of it.
    #[serde(default)]
    keep_on_server: bool,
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
struct MarkParams {
    account: String,
    emails: Vec<String>,
    seen: Option<bool>,
    flagged: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveParams {
    account: String,
    emails: Vec<String>,
    /// The folder they are shown in; their other ones stay.
    from: Option<String>,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnoozeParams {
    account: String,
    emails: Vec<String>,
    /// RFC 3339.
    until: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsnoozeParams {
    account: String,
    emails: Vec<String>,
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
    features: Vec<&'static str>,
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
    /// RFC 3339.
    snoozed_until: Option<String>,
}

impl EmailView {
    pub(crate) fn of(e: Email, cache: &Cache) -> Result<Self, Error> {
        let until = cache.snoozed_until(&e.account, &e.remote_id)?;
        Ok(Self {
            snoozed_until: until.map(|at| at.to_string()),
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{file_name, opens};

    #[test]
    fn a_file_name_cannot_leave_the_downloads_folder_or_hide() {
        assert_eq!(file_name(Some("../../.bashrc")), "bashrc");
        assert_eq!(file_name(Some("C:\\Users\\x\\run.bat")), "run.bat");
        assert_eq!(file_name(Some("a<b>:c?.txt")), "abc.txt");
        assert_eq!(file_name(Some("  ")), "attachment");
        assert_eq!(file_name(None), "attachment");
    }

    #[test]
    fn only_what_runs_nothing_opens() {
        for name in ["report.pdf", "Photo.JPG", "a.b.docx"] {
            assert!(opens(name), "{name}");
        }
        for name in [
            "invoice.pdf.exe",
            "page.html",
            "logo.svg",
            "sheet.xlsm",
            "a.desktop",
            "pdf",
            "x.pdf.",
        ] {
            assert!(!opens(name), "{name}");
        }
    }
}
