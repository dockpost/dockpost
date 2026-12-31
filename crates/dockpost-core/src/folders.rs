//! Creating, renaming, moving and deleting folders, and the rules by which the server sorts
//! incoming mail. Both change the server at once: neither waits in the outbox.

use dockpost_model::{AccountId, Mailbox, Role};
use serde::{Deserialize, Serialize};

use crate::addons::Rule;
use crate::http::Transport;
use crate::snooze::snoozed_folder;
use crate::{Core, Error};

const MAX_NAME: usize = 200;
/// The most a rule looks for in one place, and the longest text.
const MAX_WORDS: usize = 50;

/// A rule as views see it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct RuleView {
    /// Missing for a new rule.
    #[serde(default)]
    id: Option<String>,
    enabled: bool,
    #[serde(default)]
    from: Vec<String>,
    #[serde(default)]
    to: Vec<String>,
    #[serde(default)]
    subject: Vec<String>,
    #[serde(default)]
    move_to: Option<String>,
    #[serde(default)]
    mark_seen: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct RulesView {
    rules: Vec<RuleView>,
    others: bool,
}

fn invalid(what: &str) -> Error {
    Error::InvalidParams(what.to_owned())
}

/// A folder's name as the user wrote it, without the space around it.
fn name(name: &str) -> Result<&str, Error> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        return Err(invalid("the folder's name"));
    }
    Ok(name)
}

fn words(words: Vec<String>) -> Result<Vec<String>, Error> {
    let words: Vec<String> = (words.iter())
        .map(|w| w.trim().to_owned())
        .filter(|w| !w.is_empty())
        .collect();
    let fits = |w: &String| w.chars().count() <= MAX_NAME && !w.contains(char::is_control);
    if words.len() > MAX_WORDS || !words.iter().all(fits) {
        return Err(invalid("the rule's words"));
    }
    Ok(words)
}

/// Whether `id` is `above` or somewhere inside it.
fn is_within(folders: &[Mailbox], id: &str, above: &str) -> bool {
    let mut at = Some(id);
    // As many steps as there are folders: a server's circle must not go on for ever.
    for _ in 0..=folders.len() {
        match at {
            Some(id) if id == above => return true,
            Some(id) => {
                at = (folders.iter().find(|f| f.remote_id == id)).and_then(|f| f.parent.as_deref());
            }
            None => return false,
        }
    }
    false
}

impl<T: Transport> Core<T> {
    /// What the account's provider can do beyond reading and writing mail.
    pub(crate) fn features(&self, provider: &str) -> Vec<&'static str> {
        self.provider(provider)
            .map(|p| p.features())
            .unwrap_or_default()
    }

    fn folders(&self, id: &AccountId) -> Result<Vec<Mailbox>, Error> {
        // Looked up first: it takes the cache's lock too.
        let account = self.account(id)?;
        Ok(self.cache().mailboxes(&account.id)?)
    }

    /// The account's folders, and the one to change: one with a role stays as it is.
    fn own_folder(&self, id: &AccountId, folder: &str) -> Result<(Vec<Mailbox>, Mailbox), Error> {
        let folders = self.folders(id)?;
        let found = folders.iter().find(|f| f.remote_id == folder).cloned();
        let found = found.ok_or_else(|| invalid("there is no such folder"))?;
        if found.role.is_some() || snoozed_folder(&folders) == Some(folder) {
            return Err(invalid("this folder belongs to the mailbox"));
        }
        Ok((folders, found))
    }

    /// Creates a folder and returns its ID.
    pub(crate) async fn create_folder(
        &self,
        id: &AccountId,
        folder: &str,
        parent: Option<String>,
    ) -> Result<String, Error> {
        let name = name(folder)?;
        let folders = self.folders(id)?;
        if let Some(parent) = &parent
            && !folders.iter().any(|f| f.remote_id == *parent)
        {
            return Err(invalid("there is no such folder"));
        }
        let mut provider = self.start(id).await?;
        let remote_id = provider.create_folder(name, parent.as_deref()).await?;
        // Shown at once; the next sync brings it as the server has it.
        self.cache().upsert_mailboxes(&[Mailbox {
            account: id.clone(),
            remote_id: remote_id.clone(),
            name: name.to_owned(),
            parent,
            role: None,
            sort_order: 0,
            total: 0,
            unread: 0,
        }])?;
        Ok(remote_id)
    }

    /// Renames a folder, moves it into `parent` (`Some(None)`: to the top), or both.
    pub(crate) async fn update_folder(
        &self,
        id: &AccountId,
        folder: &str,
        new_name: Option<&str>,
        parent: Option<Option<String>>,
    ) -> Result<(), Error> {
        let new_name = new_name.map(name).transpose()?;
        let (folders, mut found) = self.own_folder(id, folder)?;
        if let Some(Some(parent)) = &parent {
            if !folders.iter().any(|f| f.remote_id == *parent) {
                return Err(invalid("there is no such folder"));
            }
            if is_within(&folders, parent, folder) {
                return Err(invalid("a folder cannot go into itself"));
            }
        }
        let mut provider = self.start(id).await?;
        if let Some(name) = new_name {
            provider.rename_folder(folder, name).await?;
            found.name = name.to_owned();
            self.cache()
                .upsert_mailboxes(std::slice::from_ref(&found))?;
        }
        if let Some(parent) = parent {
            let moved = provider.move_folder(folder, parent.as_deref()).await?;
            // With a new ID everything in it is new too: only a sync can tell.
            if moved == found.remote_id {
                found.parent = parent;
                self.cache().upsert_mailboxes(&[found])?;
            }
        }
        Ok(())
    }

    /// Moves a folder into the trash with all it holds; one that is there already goes for good.
    /// Returns whether it is gone.
    pub(crate) async fn remove_folder(&self, id: &AccountId, folder: &str) -> Result<bool, Error> {
        let (folders, found) = self.own_folder(id, folder)?;
        let trash = folders.iter().find(|f| f.role == Some(Role::Trash));
        let trash = trash.ok_or_else(|| invalid("this account has no trash"))?;
        if !is_within(&folders, folder, &trash.remote_id) {
            let into = Some(Some(trash.remote_id.clone()));
            self.update_folder(id, folder, None, into).await?;
            return Ok(false);
        }
        self.start(id).await?.remove_folder(folder).await?;
        let gone: Vec<String> = (folders.iter())
            .filter(|f| is_within(&folders, &f.remote_id, &found.remote_id))
            .map(|f| f.remote_id.clone())
            .collect();
        self.cache().remove_mailboxes(id, &gone)?;
        Ok(true)
    }

    pub(crate) async fn rules(&self, id: &AccountId) -> Result<RulesView, Error> {
        let found = self.start(id).await?.rules().await?;
        let view = |r: Rule| RuleView {
            id: Some(r.id),
            enabled: r.enabled,
            from: r.from,
            to: r.to,
            subject: r.subject,
            move_to: r.move_to,
            mark_seen: r.mark_seen,
        };
        Ok(RulesView {
            rules: found.rules.into_iter().map(view).collect(),
            others: found.others,
        })
    }

    /// Adds a rule, or changes the one with its ID.
    pub(crate) async fn save_rule(&self, id: &AccountId, rule: RuleView) -> Result<(), Error> {
        let rule = Rule {
            id: rule.id.unwrap_or_default(),
            enabled: rule.enabled,
            from: words(rule.from)?,
            to: words(rule.to)?,
            subject: words(rule.subject)?,
            move_to: rule.move_to,
            mark_seen: rule.mark_seen,
        };
        if rule.from.is_empty() && rule.to.is_empty() && rule.subject.is_empty() {
            return Err(invalid("a rule needs something to look for"));
        }
        if rule.move_to.is_none() && !rule.mark_seen {
            return Err(invalid("a rule needs something to do"));
        }
        if let Some(target) = &rule.move_to {
            let folders = self.folders(id)?;
            if !folders.iter().any(|f| f.remote_id == *target) {
                return Err(invalid("there is no such folder"));
            }
        }
        self.start(id).await?.save_rule(&rule).await
    }
}
