//! Who sends the user newsletters
//! ([ADR 27](../../../docs/decisions/0027-the-core-lists-newsletters-from-one-message-per-sender.md)):
//! the newest message of each frequent sender says whether it can be unsubscribed from.

use std::collections::HashMap;

use dockpost_cache::Sender;
use dockpost_model::{AccountId, Timestamp};
use serde_json::{Value, json};

use crate::http::Transport;
use crate::unsubscribe::{HEADERS, offers};
use crate::{Core, Error};

const YEAR_MS: i64 = 365 * 86_400_000;
/// The contract's limit.
const AT_ONCE: usize = 100;

fn a_year_ago() -> Timestamp {
    let then = Timestamp::now().as_millisecond() - YEAR_MS;
    Timestamp::from_millisecond(then).unwrap_or(Timestamp::UNIX_EPOCH)
}

impl<T: Transport> Core<T> {
    fn mail_accounts(&self) -> Result<Vec<AccountId>, Error> {
        let accounts = self.accounts()?.into_iter();
        Ok(accounts
            .filter(|a| a.uses("mail.store"))
            .map(|a| a.id)
            .collect())
    }

    /// The newsletters known so far, and whether that is all of them.
    pub(crate) fn newsletters(&self) -> Result<Value, Error> {
        let mut known = Vec::new();
        let mut complete = true;
        for id in self.mail_accounts()? {
            for sender in self.cache().frequent_senders(&id, a_year_ago())? {
                complete &= sender.current;
                if sender.offers == Some(true) {
                    known.push(json!({
                        "account": id.0,
                        "address": sender.address,
                        "name": sender.name,
                        "count": sender.count,
                        "last": sender.last.to_string(),
                        "email": sender.email,
                    }));
                }
            }
        }
        Ok(json!({ "newsletters": known, "complete": complete }))
    }

    /// Asks the servers about the senders not known yet; `on_found` hears of every step.
    /// Does nothing while another call is at it.
    pub async fn look_for_newsletters(
        &self,
        on_found: &mut (dyn FnMut(&AccountId, Result<(), &Error>) + Send),
    ) -> Result<(), Error> {
        let Ok(_only_one) = self.asking.try_lock() else {
            return Ok(());
        };
        for id in self.mail_accounts()? {
            let mut unknown = self.cache().frequent_senders(&id, a_year_ago())?;
            unknown.retain(|sender| !sender.current);
            for senders in unknown.chunks(AT_ONCE) {
                let asked = self.ask_senders(&id, senders).await;
                on_found(&id, asked.as_ref().map(|_| ()));
                if asked.is_err() {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn ask_senders(&self, id: &AccountId, senders: &[Sender]) -> Result<(), Error> {
        let emails: Vec<String> = senders.iter().map(|s| s.email.clone()).collect();
        let found = self
            .start(id)
            .await?
            .headers_of_many(&emails, &HEADERS)
            .await?;
        let found: HashMap<_, _> = found.into_iter().collect();
        let cache = self.cache();
        for sender in senders {
            let offers = found.get(&sender.email).is_some_and(|h| offers(h));
            cache.put_newsletter(id, sender, offers)?;
        }
        Ok(())
    }
}
