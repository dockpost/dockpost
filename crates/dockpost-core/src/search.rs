//! The shell's search across every account's mail, calendars, tasks and contacts.

use dockpost_cache::EmailQuery;
use dockpost_model::{Account, AccountId, Contact, Mailbox, TimeZone, Timestamp};
use serde::Serialize;

use crate::addons::find;
use crate::api::EmailView;
use crate::calendar::EventView;
use crate::contacts::CONTACTS;
use crate::http::Transport;
use crate::query::Query;
use crate::tasks::TaskView;
use crate::{Core, Error};

/// How many hits of each kind a search returns, and how many emails once the user asks for more.
const PER_KIND: usize = 8;
const MORE_EMAILS: usize = 100;

/// What a search found, each kind in the shapes views get from the SDK.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    emails: Vec<EmailHit>,
    /// There are more emails than these.
    more_emails: bool,
    mailboxes: Vec<MailboxHit>,
    events: Vec<EventView>,
    tasks: Vec<TaskView>,
    contacts: Vec<Contact>,
}

#[derive(Serialize)]
struct EmailHit {
    account: String,
    email: EmailView,
}

/// A mail folder whose name fits.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MailboxHit {
    account: String,
    account_name: String,
    mailbox: String,
    name: String,
}

/// The emails a server found.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerResults {
    emails: Vec<EmailHit>,
    more_emails: bool,
}

/// The query as a provider takes it, which knows one folder at most: `fits` sees to the others.
fn on_server(query: &EmailQuery) -> find::Query {
    let one = match query.mailboxes.as_deref() {
        Some([(_, id)]) => Some(id.clone()),
        _ => None,
    };
    find::Query {
        words: query.words.clone(),
        from: query.from.clone(),
        to: query.to.clone(),
        subject: query.subject.clone(),
        mailbox: one,
        since: query.since.map(Timestamp::as_millisecond),
        before: query.before.map(Timestamp::as_millisecond),
        has_attachment: query.has_attachment,
    }
}

impl<T: Transport> Core<T> {
    /// The emails the account's server finds for `query`; none if it cannot search. Those not
    /// on the device yet are added, so views can work with them like with any other.
    pub async fn search_server(
        &self,
        id: &AccountId,
        query: &str,
        more: bool,
        zone: &TimeZone,
    ) -> Result<ServerResults, Error> {
        let account = self.account(id)?;
        let query = Query::parse(query, zone);
        let mailboxes = self.cache().mailboxes(id)?;
        let query = query.within(&[(&account, mailboxes)]);
        let provider = self.provider(&account.provider)?;
        let mut results = ServerResults {
            emails: Vec::new(),
            more_emails: false,
        };
        let nowhere = query.mailboxes.as_ref().is_some_and(Vec::is_empty);
        let asks = query != EmailQuery::default() && !nowhere;
        if !asks || !account.uses("mail.store") || !provider.searches(!query.filters()) {
            return Ok(results);
        }
        let limit = if more { MORE_EMAILS } else { PER_KIND };
        let found = provider
            .start(self.http.clone(), &account)
            .await?
            .find(&on_server(&query), limit as u32 + 1)
            .await?;
        results.more_emails = found.len() > limit;
        let mut cache = self.cache();
        for email in found.into_iter().take(limit) {
            // The device's copy may hold a change the server does not have yet.
            let email = match cache.email(id, &email.id)? {
                Some(email) => email,
                None => {
                    let email = email.into_model(id)?;
                    cache.upsert_emails(std::slice::from_ref(&email))?;
                    email
                }
            };
            if query.fits(&email) {
                results.emails.push(EmailHit {
                    account: id.0.clone(),
                    email: EmailView::of(email, &cache)?,
                });
            }
        }
        Ok(results)
    }

    /// The emails, folders, events, tasks and contacts that contain every word of `query`, among
    /// the accounts that use each kind; with a filter such as `from:maria` only emails.
    pub fn search(&self, query: &str, more: bool, zone: &TimeZone) -> Result<SearchResults, Error> {
        let limit = if more { MORE_EMAILS } else { PER_KIND };
        let query = Query::parse(query, zone);
        let words: Vec<&str> = if query.filters() {
            Vec::new()
        } else {
            query.email.words.iter().map(String::as_str).collect()
        };
        let accounts = self.accounts()?;
        let using = |contract: &str| -> Vec<AccountId> {
            accounts
                .iter()
                .filter(|a| a.uses(contract))
                .map(|a| a.id.clone())
                .collect()
        };
        let cache = self.cache();
        let mut folders: Vec<(&Account, Vec<Mailbox>)> = Vec::new();
        for account in accounts.iter().filter(|a| a.uses("mail.store")) {
            folders.push((account, cache.mailboxes(&account.id)?));
        }
        let wanted = query.within(&folders);
        let emails = cache.search_emails(&wanted, &using("mail.store"), limit as u64 + 1)?;
        let mut mailboxes = Vec::new();
        let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        for (account, all) in folders {
            for mailbox in all {
                let name = mailbox.name.to_lowercase();
                if !lower.is_empty() && lower.iter().all(|w| name.contains(w)) {
                    mailboxes.push(MailboxHit {
                        account: account.id.0.clone(),
                        account_name: account.name.clone(),
                        mailbox: mailbox.remote_id,
                        name: mailbox.name,
                    });
                }
            }
        }
        mailboxes.truncate(PER_KIND);
        Ok(SearchResults {
            more_emails: emails.len() > limit,
            emails: emails
                .into_iter()
                .take(limit)
                .map(|e| {
                    Ok(EmailHit {
                        account: e.account.0.clone(),
                        email: EmailView::of(e, &cache)?,
                    })
                })
                .collect::<Result<_, Error>>()?,
            mailboxes,
            events: cache
                .search_events(
                    &words,
                    &using("calendar.store"),
                    Timestamp::now(),
                    PER_KIND as u64,
                )?
                .into_iter()
                .map(|event| EventView::of(event, &cache))
                .collect::<Result<_, _>>()?,
            tasks: cache
                .search_tasks(&words, &using("tasks.store"), PER_KIND as u64)?
                .into_iter()
                .map(TaskView::from)
                .collect(),
            contacts: cache.search_contacts(&words, &using(CONTACTS), PER_KIND as u64)?,
        })
    }
}
