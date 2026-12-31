//! Snoozed messages wait in a folder on the server, and the device knows until when
//! ([ADR 26](../../../docs/decisions/0026-snoozed-messages-wait-in-a-folder-the-device-knows-the-time.md)).

use dockpost_cache::{Cache, Snooze};
use dockpost_model::{AccountId, Email, Mailbox, Role, Timestamp};

use crate::addons::EmailUpdate;
use crate::http::Transport;
use crate::outbox::{UPDATE, enqueue_changes};
use crate::{Core, Error};

const FOLDER: &str = "Snoozed";
/// How long the device remembers a snooze whose message it cannot find.
const FORGET_MS: i64 = 30 * 86_400_000;

fn inbox(folders: &[Mailbox]) -> Option<&Mailbox> {
    folders.iter().find(|f| f.role == Some(Role::Inbox))
}

/// The folder for snoozed messages. Some servers keep every folder below the inbox.
pub(crate) fn snoozed_folder(folders: &[Mailbox]) -> Option<&str> {
    let inbox = inbox(folders).map(|f| f.remote_id.as_str());
    let top = |f: &&Mailbox| f.parent.is_none() || f.parent.as_deref() == inbox;
    folders
        .iter()
        .filter(|f| f.role.is_none() && f.name.eq_ignore_ascii_case(FOLDER))
        .find(top)
        .map(|f| f.remote_id.as_str())
}

/// Where a message goes back to: its old mailboxes that still exist, or else the inbox.
fn way_back(back_to: &[String], folders: &[Mailbox]) -> Result<Vec<String>, Error> {
    let snoozed = snoozed_folder(folders);
    let there =
        |id: &&String| snoozed != Some(id.as_str()) && folders.iter().any(|f| f.remote_id == **id);
    let mut back: Vec<String> = back_to.iter().filter(there).cloned().collect();
    if back.is_empty() {
        let inbox = inbox(folders).ok_or(Error::Unsupported)?;
        back.push(inbox.remote_id.clone());
    }
    Ok(back)
}

fn move_to(mailboxes: Vec<String>, seen: Option<bool>) -> EmailUpdate {
    EmailUpdate {
        mailboxes: Some(mailboxes),
        seen,
        flagged: None,
    }
}

impl<T: Transport> Core<T> {
    /// Moves messages into the folder for snoozed ones, which is created on first use, until
    /// `until`. One that waits already gets the new time.
    pub(crate) async fn snooze(
        &self,
        id: &AccountId,
        emails: &[String],
        until: Timestamp,
    ) -> Result<(), Error> {
        let now = Timestamp::now().as_millisecond();
        if until.as_millisecond() <= now {
            return Err(Error::InvalidParams(
                "mail.snooze: a time in the future".to_owned(),
            ));
        }
        let id = &self.account(id)?.id;
        let folder = snoozed_folder(&self.cache().mailboxes(id)?).map(str::to_owned);
        let folder = match folder {
            Some(folder) => folder,
            None => self.create_folder(id, FOLDER, None).await?,
        };
        {
            // In one go: a message in the inbox with a snooze would lose it.
            let mut cache = self.cache();
            let waiting = cache.snoozes(id)?;
            let mut changes = Vec::new();
            for email in emails {
                let Some(email) = cache.email(id, email)? else {
                    continue;
                };
                let before = (waiting.iter()).find(|s| s.email == email.remote_id && !s.returned);
                let there = email.mailboxes.contains(&folder);
                let back_to = match before {
                    Some(before) if there => before.back_to.clone(),
                    _ => email.mailboxes.clone(),
                };
                cache.put_snooze(
                    id,
                    &Snooze {
                        email: email.remote_id.clone(),
                        until_ms: until.as_millisecond(),
                        since_ms: now,
                        back_to,
                        received_at_ms: email.received_at.as_millisecond(),
                        subject: email.subject,
                        returned: false,
                    },
                )?;
                if !there || email.mailboxes.len() > 1 {
                    changes.push((email.remote_id, move_to(vec![folder.clone()], None)));
                }
            }
            enqueue_changes(&mut cache, id, &changes, UPDATE)?;
        }
        self.flush_now(id).await
    }

    /// Brings messages back at once, as they are.
    pub(crate) async fn unsnooze(&self, id: &AccountId, emails: &[String]) -> Result<(), Error> {
        {
            let mut cache = self.cache();
            let folders = cache.mailboxes(id)?;
            let waiting = cache.snoozes(id)?;
            let mut changes = Vec::new();
            for email in emails {
                let known = waiting.iter().find(|s| s.email == *email);
                let back = way_back(known.map_or(&[], |s| &s.back_to), &folders)?;
                changes.push((email.clone(), move_to(back, None)));
                cache.remove_snooze(id, email)?;
            }
            enqueue_changes(&mut cache, id, &changes, UPDATE)?;
        }
        self.flush_now(id).await
    }

    /// Brings back every message whose time has come, unread, and returns them with their
    /// accounts, for the app to tell of.
    pub async fn wake_snoozed(&self) -> Result<Vec<(AccountId, Vec<Email>)>, Error> {
        let now = Timestamp::now().as_millisecond();
        let mut woken = Vec::new();
        for account in self.accounts()? {
            let emails = self.wake(&account.id, |_, s| Ok(s.until_ms <= now)).await?;
            if !emails.is_empty() {
                woken.push((account.id, emails));
            }
        }
        Ok(woken)
    }

    /// Brings back every message whose conversation has gone on.
    pub(crate) async fn wake_answered(&self, id: &AccountId) -> Result<(), Error> {
        self.wake(id, |cache, s| match cache.snoozed_email(id, s)? {
            Some(email) => Ok(cache.answered_since(&email, s.since_ms)?),
            None => Ok(false),
        })
        .await
        .map(drop)
    }

    async fn wake(
        &self,
        id: &AccountId,
        ends: impl Fn(&Cache, &Snooze) -> Result<bool, Error>,
    ) -> Result<Vec<Email>, Error> {
        let mut woken = Vec::new();
        {
            let mut cache = self.cache();
            let snoozes = cache.snoozes(id)?;
            if snoozes.is_empty() {
                return Ok(woken);
            }
            let now = Timestamp::now().as_millisecond();
            let folders = cache.mailboxes(id)?;
            let folder = snoozed_folder(&folders);
            let mut changes = Vec::new();
            for snooze in snoozes {
                let Some(email) = cache.snoozed_email(id, &snooze)? else {
                    if snooze.until_ms + FORGET_MS < now {
                        cache.remove_snooze(id, &snooze.email)?;
                    }
                    continue;
                };
                if snooze.returned {
                    continue;
                }
                // Moved out of the folder, here or elsewhere.
                if folder.is_some_and(|f| !email.mailboxes.iter().any(|m| m == f)) {
                    cache.remove_snooze(id, &email.remote_id)?;
                    continue;
                }
                if !ends(&cache, &snooze)? {
                    continue;
                }
                let back = way_back(&snooze.back_to, &folders)?;
                changes.push((email.remote_id.clone(), move_to(back, Some(false))));
                cache.put_snooze(
                    id,
                    &Snooze {
                        email: email.remote_id.clone(),
                        until_ms: now,
                        returned: true,
                        ..snooze
                    },
                )?;
                woken.push(email);
            }
            enqueue_changes(&mut cache, id, &changes, UPDATE)?;
        }
        if !woken.is_empty() {
            // What the server refuses is back in the folder, without a time.
            let _ = self.flush_now(id).await;
        }
        Ok(woken)
    }
}
