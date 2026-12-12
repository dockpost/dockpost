//! The shell's search across every account's mail, calendars and tasks.

use dockpost_model::{AccountId, Timestamp};
use serde::Serialize;

use crate::api::EmailView;
use crate::calendar::EventView;
use crate::http::Transport;
use crate::tasks::TaskView;
use crate::{Core, Error};

/// How many hits of each kind one search returns.
const PER_KIND: u64 = 8;

/// What a search found, each kind in the shapes views get from the SDK.
#[derive(Serialize)]
pub struct SearchResults {
    emails: Vec<EmailHit>,
    events: Vec<EventView>,
    tasks: Vec<TaskView>,
}

#[derive(Serialize)]
struct EmailHit {
    account: String,
    email: EmailView,
}

impl<T: Transport> Core<T> {
    /// The emails, events and tasks that contain every word of `query`, among the accounts
    /// that use each kind.
    pub fn search(&self, query: &str) -> Result<SearchResults, Error> {
        let words: Vec<&str> = query.split_whitespace().collect();
        let accounts = self.accounts()?;
        let using = |contract: &str| -> Vec<AccountId> {
            accounts
                .iter()
                .filter(|a| a.uses(contract))
                .map(|a| a.id.clone())
                .collect()
        };
        let cache = self.cache();
        Ok(SearchResults {
            emails: cache
                .search_emails(&words, &using("mail.store"), PER_KIND)?
                .into_iter()
                .map(|e| EmailHit {
                    account: e.account.0.clone(),
                    email: e.into(),
                })
                .collect(),
            events: cache
                .search_events(&words, &using("calendar.store"), Timestamp::now(), PER_KIND)?
                .into_iter()
                .map(EventView::from)
                .collect(),
            tasks: cache
                .search_tasks(&words, &using("tasks.store"), PER_KIND)?
                .into_iter()
                .map(TaskView::from)
                .collect(),
        })
    }
}
