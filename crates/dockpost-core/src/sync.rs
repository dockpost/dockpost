//! Keeping the cache in step with the server. The provider add-on says what
//! changed; the core stores it, and listens for push where the provider names a
//! channel, polling where it does not. It also keeps the bodies of recent mail on the device
//! ([ADR 17](../../../docs/decisions/0017-the-device-holds-the-whole-list-and-recent-messages.md)).

use std::time::Duration;

use dockpost_cache::Body;
use dockpost_model::{Account, AccountId, Email, TimeZone, Timestamp};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::addons::{Changes, Instance, MessageBody, News as Heard, States, calendar};
use crate::contacts::CONTACTS;
use crate::guests::{self, INVITES};
use crate::http::{HttpRequest, Method, Transport};
use crate::outbox::{keep_queued, settled};
use crate::{Core, Error, render};

/// Rounds of changes per sync while the provider reports more.
const MAX_ROUNDS: usize = 50;
/// Rounds of mail before calendars and tasks get their turn, and in all: a provider hands out
/// every email an account has, some hundred per round.
const FIRST_MAIL_ROUNDS: usize = 4;
const MAX_MAIL_ROUNDS: usize = 5000;
/// While older mail comes in, views hear of every so many rounds.
const PROGRESS_EVERY: usize = 10;

/// Emails received in this many days are fetched ahead, for reading without a connection.
const BODIES_AHEAD_DAYS: i64 = 30;
/// Stored bodies are forgotten after this many days.
const BODIES_KEPT_DAYS: i64 = 90;
/// The most bodies fetched ahead after one sync, and how many a provider is asked for at once.
const MAX_BODIES: u64 = 2000;
const BODIES_AT_ONCE: usize = 20;
const POLL_INTERVAL: Duration = Duration::from_secs(300);
/// Mail comes sooner: every minute, where the server does not tell of it.
const MAIL_POLL_INTERVAL: Duration = Duration::from_secs(60);
const MAIL_POLLS: u64 = POLL_INTERVAL.as_secs() / MAIL_POLL_INTERVAL.as_secs();
const RETRY_MIN: Duration = Duration::from_secs(15);
const RETRY_MAX: Duration = Duration::from_secs(300);

const MAILBOX: &str = "Mailbox";
const EMAIL: &str = "Email";
const CALENDAR_EVENT: &str = "CalendarEvent";
const TASK: &str = "Task";
const CONTACT: &str = "Contact";
/// What the user was told of, as [`News`].
const NEWS: &str = "news";
const MAX_NEWS: u64 = 500;
/// How much later than others received after it an email may come in and still be news.
const NEWS_SLACK_MS: i64 = 10 * 60 * 1000;

/// Which emails in the inbox are no news any more: those received before `since_ms`, and
/// `told`, by ID.
#[derive(Serialize, Deserialize)]
struct News {
    since_ms: i64,
    told: Vec<String>,
}
/// Set while an account's first mail sync has not finished.
const FIRST_SYNC: &str = "FirstSync";

const DAY_MS: i64 = 86_400_000;

/// How many objects a sync created, updated or removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub mailboxes: usize,
    pub emails: usize,
    pub events: usize,
    pub tasks: usize,
    pub contacts: usize,
}

/// What a sync has got done, for those who show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Synced {
    /// Some of the mail; more is coming.
    Progress,
    Mail,
    Calendar,
    Tasks,
    Contacts,
    /// More is known about who sends newsletters.
    Newsletters,
}

/// The occurrences calendars sync (ADR 5): from 60 days before the current month starts
/// to 305 days after, 365 days in all.
pub(crate) fn calendar_window(now: Timestamp) -> calendar::Span {
    let month = now
        .to_zoned_datetime(TimeZone::UTC)
        .date()
        .first_of_month()
        .to_zoned_datetime(TimeZone::UTC)
        .map_or(now.as_millisecond(), |z| z.timestamp().as_millisecond());
    calendar::Span {
        start: month - 60 * DAY_MS,
        end: month + 305 * DAY_MS,
    }
}

impl<T: Transport> Core<T> {
    /// Brings the cached mail, calendars, tasks and contacts of an account up to date, as far as it
    /// uses them.
    pub async fn sync_account(&self, id: &AccountId) -> Result<SyncReport, Error> {
        self.sync_parts(id, &mut |_| {}).await
    }

    /// Syncs mail, then calendars, tasks and contacts; `on_synced` hears of each as it is done.
    async fn sync_parts(
        &self,
        id: &AccountId,
        on_synced: &mut (dyn FnMut(Synced) + Send),
    ) -> Result<SyncReport, Error> {
        let account = self.account(id)?;
        // A server may offer calendars before its provider add-on can serve them.
        let provider = self.provider(&account.provider)?;
        let calendars = account.uses("calendar.store") && provider.serves_calendars();
        let tasks = account.uses("tasks.store") && provider.serves_tasks();
        let contacts = account.uses(CONTACTS) && provider.serves_contacts();
        let mut report = SyncReport::default();
        let mut more = false;
        if account.uses("mail.store") || !(calendars || tasks || contacts) {
            more = self
                .sync_mail(&account, 0..FIRST_MAIL_ROUNDS, on_synced, &mut report)
                .await?;
            on_synced(Synced::Mail);
        }
        if calendars {
            report.events = self.sync_calendars(&account).await?;
            on_synced(Synced::Calendar);
        }
        if tasks {
            report.tasks = self.sync_tasks(&account).await?;
            on_synced(Synced::Tasks);
        }
        if contacts {
            report.contacts = self.sync_contacts(&account).await?;
            on_synced(Synced::Contacts);
        }
        if more {
            let rounds = FIRST_MAIL_ROUNDS..MAX_MAIL_ROUNDS;
            self.sync_mail(&account, rounds, on_synced, &mut report)
                .await?;
            on_synced(Synced::Mail);
        }
        Ok(report)
    }

    /// Brings the cached task lists and tasks up to date.
    pub(crate) async fn sync_tasks(&self, account: &Account) -> Result<usize, Error> {
        let id = &account.id;
        let mut provider = self
            .provider(&account.provider)?
            .start_tasks(self.http.clone(), account)
            .await?;
        let mut changed = 0;
        for _ in 0..MAX_ROUNDS {
            let state = self.cache().sync_state(id, TASK)?;
            let changes = provider.sync(state.as_deref()).await?;
            let lists: Vec<_> = changes
                .lists
                .into_iter()
                .map(|l| l.into_model(id))
                .collect();
            let tasks = changes
                .tasks
                .into_iter()
                .map(|t| t.into_model(id))
                .collect::<Result<Vec<_>, _>>()?;
            let mut cache = self.cache();
            cache.replace_task_lists(id, &lists)?;
            if changes.tasks_reset {
                cache.remove_all_tasks(id)?;
            }
            cache.remove_tasks(id, &changes.removed_tasks)?;
            cache.upsert_tasks(&tasks)?;
            match &changes.state {
                Some(state) => cache.set_sync_state(id, TASK, state)?,
                None => cache.remove_sync_state(id, TASK)?,
            }
            changed += tasks.len() + changes.removed_tasks.len();
            if !changes.more {
                break;
            }
        }
        Ok(changed)
    }

    /// Brings the cached address books and contacts up to date.
    pub(crate) async fn sync_contacts(&self, account: &Account) -> Result<usize, Error> {
        let id = &account.id;
        let mut provider = self
            .provider(&account.provider)?
            .start_contacts(self.http.clone(), account)
            .await?;
        let mut changed = 0;
        for _ in 0..MAX_ROUNDS {
            let state = self.cache().sync_state(id, CONTACT)?;
            let changes = provider.sync(state.as_deref()).await?;
            let books = changes.books.into_iter().map(|b| b.into_model(id));
            let contacts = changes.contacts.into_iter().map(|c| c.into_model(id));
            let contacts: Vec<_> = contacts.collect();
            let mut cache = self.cache();
            cache.replace_address_books(id, &books.collect::<Vec<_>>())?;
            if changes.contacts_reset {
                cache.remove_all_contacts(id)?;
            }
            cache.remove_contacts(id, &changes.removed_contacts)?;
            cache.upsert_contacts(&contacts)?;
            match &changes.state {
                Some(state) => cache.set_sync_state(id, CONTACT, state)?,
                None => cache.remove_sync_state(id, CONTACT)?,
            }
            changed += contacts.len() + changes.removed_contacts.len();
            if !changes.more {
                break;
            }
        }
        Ok(changed)
    }

    /// Brings the cached calendars and the events within the window up to date.
    pub(crate) async fn sync_calendars(&self, account: &Account) -> Result<usize, Error> {
        let id = &account.id;
        let mut provider = self
            .provider(&account.provider)?
            .start_calendar(self.http.clone(), account)
            .await?;
        let window = calendar_window(Timestamp::now());
        let mut changed = 0;
        for _ in 0..MAX_ROUNDS {
            let state = self.cache().sync_state(id, CALENDAR_EVENT)?;
            let synced = provider.sync(state.as_deref(), window).await?;
            let changes = synced.changes;
            let calendars: Vec<_> = changes
                .calendars
                .into_iter()
                .map(|c| c.into_model(id))
                .collect();
            let events = changes
                .events
                .into_iter()
                .map(|e| e.into_model(id))
                .collect::<Result<Vec<_>, _>>()?;
            let mut cache = self.cache();
            cache.replace_calendars(id, &calendars)?;
            if changes.events_reset {
                cache.remove_all_events(id)?;
            }
            cache.remove_events(id, &changes.removed_events)?;
            cache.upsert_events(&events)?;
            cache.set_reminders(id, &synced.reminders)?;
            cache.set_event_meetings(id, &guests::stored(synced.meetings))?;
            match synced.invites {
                Some(invites) => cache.set_sync_state(id, INVITES, &invites.to_string())?,
                None => cache.remove_sync_state(id, INVITES)?,
            }
            match &changes.state {
                Some(state) => cache.set_sync_state(id, CALENDAR_EVENT, state)?,
                None => cache.remove_sync_state(id, CALENDAR_EVENT)?,
            }
            changed += events.len() + changes.removed_events.len();
            if !changes.more {
                break;
            }
        }
        Ok(changed)
    }

    /// Whether the account's first mail sync is still running.
    pub(crate) fn first_sync(&self, id: &AccountId) -> Result<bool, Error> {
        Ok(self.cache().sync_state(id, FIRST_SYNC)?.is_some())
    }

    /// The unread emails that came into the inbox since the last call, newest first. None
    /// during the first sync, whose mail is not news.
    pub fn new_mail(&self, id: &AccountId) -> Result<Vec<Email>, Error> {
        let first = self.first_sync(id)?;
        let cache = self.cache();
        let before: Option<News> = cache
            .sync_state(id, NEWS)?
            .and_then(|state| serde_json::from_str(&state).ok());
        let since = before.as_ref().map_or(0, |b| b.since_ms);
        let mut arrived = cache.arrived(id, since, MAX_NEWS)?;
        let mut news = before.unwrap_or_else(|| News {
            since_ms: 0,
            told: arrived.iter().map(|e| e.remote_id.clone()).collect(),
        });
        arrived.retain(|email| !news.told.contains(&email.remote_id));
        // A server's clock may be ahead, and mail does not come in the order of its times.
        let newest = arrived.first().map(|e| e.received_at.as_millisecond());
        let reached = newest
            .unwrap_or(i64::MAX)
            .min(Timestamp::now().as_millisecond())
            - NEWS_SLACK_MS;
        let told = arrived.iter().map(|e| e.remote_id.clone());
        news.told.extend(told);
        let forget = news.told.len().saturating_sub(2 * MAX_NEWS as usize);
        news.told.drain(..forget);
        news.since_ms = news.since_ms.max(reached);
        let state = serde_json::to_string(&news).expect("the news always serializes");
        cache.set_sync_state(id, NEWS, &state)?;
        arrived.retain(|email| !first && !email.flags.seen);
        Ok(arrived)
    }

    /// Runs these rounds of the mail sync, or as many as it takes; whether more is waiting.
    async fn sync_mail(
        &self,
        account: &Account,
        rounds: std::ops::Range<usize>,
        on_synced: &mut (dyn FnMut(Synced) + Send),
        report: &mut SyncReport,
    ) -> Result<bool, Error> {
        let id = &account.id;
        // Local changes first, so the server's answer already includes them.
        self.flush(id).await?;
        let mut provider = self
            .provider(&account.provider)?
            .start(self.http.clone(), account)
            .await?;
        if self.cache().sync_state(id, EMAIL)?.is_none() {
            self.cache().set_sync_state(id, FIRST_SYNC, "running")?;
            on_synced(Synced::Progress);
        }
        for round in rounds {
            let (states, settled) = {
                let cache = self.cache();
                let states = States {
                    mailboxes: cache.sync_state(id, MAILBOX)?,
                    emails: cache.sync_state(id, EMAIL)?,
                };
                (states, settled(&cache, id)?)
            };
            let changes = provider.sync(&states).await?;
            let more = changes.more;
            self.apply(account, changes, settled, report)?;
            if !more {
                self.cache().remove_sync_state(id, FIRST_SYNC)?;
                self.wake_answered(id).await?;
                return Ok(false);
            }
            if round < FIRST_MAIL_ROUNDS || round % PROGRESS_EVERY == 0 {
                on_synced(Synced::Progress);
            }
        }
        Ok(true)
    }

    /// An email's body: the stored one, or else the server's, which is stored.
    pub(crate) async fn body(&self, id: &AccountId, email: &str) -> Result<Option<Body>, Error> {
        if let Some(body) = self.cache().body(id, email)? {
            return Ok(Some(body));
        }
        let Some(body) = self.start(id).await?.body(email).await? else {
            return Ok(None);
        };
        self.keep_body(id, email, body).map(Some)
    }

    fn keep_body(&self, id: &AccountId, email: &str, body: MessageBody) -> Result<Body, Error> {
        let MessageBody { html, text } = body;
        let words = render::words(html.as_deref(), text.as_deref());
        let body = Body { html, text };
        self.cache()
            .put_body(id, email, &body, &words, Timestamp::now())?;
        Ok(body)
    }

    /// Stores the bodies of recent emails that have none yet, newest first, and forgets old ones.
    pub(crate) async fn fetch_bodies(&self, id: &AccountId) -> Result<(), Error> {
        let account = self.account(id)?;
        let provider = self.provider(&account.provider)?;
        if !provider.serves_bodies() {
            return Ok(());
        }
        let ago = |days| {
            let then = Timestamp::now().as_millisecond() - days * DAY_MS;
            Timestamp::from_millisecond(then).unwrap_or(Timestamp::UNIX_EPOCH)
        };
        let missing = {
            let cache = self.cache();
            cache.drop_bodies(id, ago(BODIES_KEPT_DAYS))?;
            cache.emails_without_body(id, ago(BODIES_AHEAD_DAYS), MAX_BODIES)?
        };
        if missing.is_empty() {
            return Ok(());
        }
        let mut provider = provider.start(self.http.clone(), &account).await?;
        for emails in missing.chunks(BODIES_AT_ONCE) {
            match provider.bodies(emails).await {
                Ok(bodies) => {
                    for (email, body) in bodies {
                        self.keep_body(id, &email, body)?;
                    }
                }
                Err(error) if error.is_temporary() => return Err(error),
                // Such as an answer that is too large: these open from the server.
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// `settled` is from before the server was asked.
    fn apply(
        &self,
        account: &Account,
        changes: Changes,
        settled: Option<u64>,
        report: &mut SyncReport,
    ) -> Result<(), Error> {
        let id = &account.id;
        let mut mailboxes: Vec<_> = changes
            .mailboxes
            .into_iter()
            .map(|m| m.into_model(id))
            .collect();
        let mut emails = changes
            .emails
            .into_iter()
            .map(|e| e.into_model(id))
            .collect::<Result<Vec<_>, _>>()?;

        let mut cache = self.cache();
        let known = cache.mailboxes(id)?;
        // Counted before or while the server heard of a change made here: the counts here are
        // newer, and the next sync asks for the server's again.
        let outdated = settled != Some(cache.changes());
        if outdated {
            for mailbox in &mut mailboxes {
                if let Some(known) = known.iter().find(|k| k.remote_id == mailbox.remote_id) {
                    (mailbox.total, mailbox.unread) = (known.total, known.unread);
                }
            }
        }
        let mut removed_mailboxes = changes.removed_mailboxes;
        if changes.mailboxes_complete {
            removed_mailboxes.extend(
                known
                    .into_iter()
                    .map(|m| m.remote_id)
                    .filter(|cached| !mailboxes.iter().any(|m| &m.remote_id == cached)),
            );
        }
        cache.remove_mailboxes(id, &removed_mailboxes)?;
        cache.upsert_mailboxes(&mailboxes)?;
        if changes.emails_reset {
            cache.remove_all_emails(id)?;
        }
        cache.remove_emails(id, &changes.removed_emails)?;
        keep_queued(&cache, id, &mut emails)?;
        cache.upsert_emails(&emails)?;
        let states = [
            (MAILBOX, changes.states.mailboxes),
            (EMAIL, changes.states.emails),
        ];
        for (collection, state) in states.into_iter().skip(usize::from(outdated)) {
            match state {
                Some(state) => cache.set_sync_state(id, collection, &state)?,
                None => cache.remove_sync_state(id, collection)?,
            }
        }
        report.mailboxes += mailboxes.len() + removed_mailboxes.len();
        report.emails += emails.len() + changes.removed_emails.len();
        Ok(())
    }

    /// Syncs the account, then keeps syncing whenever the server reports a change,
    /// until the account is removed. `on_sync` hears of every part and every failure.
    /// Failures fall back to retries with a delay that grows until push was connected again;
    /// every retry starts with a sync, so nothing waits for push. Bodies are fetched ahead
    /// alongside, after each sync of the mail.
    pub async fn watch(
        &self,
        id: &AccountId,
        on_sync: &mut (dyn FnMut(Result<Synced, &Error>) + Send),
    ) -> Error {
        let mail = Notify::new();
        let mut on_sync = |result: Result<Synced, &Error>| {
            if matches!(result, Ok(Synced::Mail)) {
                mail.notify_one();
            }
            on_sync(result);
        };
        let ahead = async {
            loop {
                mail.notified().await;
                // Nobody waits for these: the next sync tries again.
                let _ = self.fetch_bodies(id).await;
            }
        };
        tokio::select! {
            error = self.keep_in_sync(id, &mut on_sync) => error,
            () = ahead => unreachable!("the loop never ends"),
        }
    }

    async fn keep_in_sync(
        &self,
        id: &AccountId,
        on_sync: &mut (dyn FnMut(Result<Synced, &Error>) + Send),
    ) -> Error {
        let mut delay = RETRY_MIN;
        loop {
            let mut connected = false;
            let watched = self
                .watch_once(id, &mut |part| on_sync(Ok(part)), &mut connected)
                .await;
            if connected {
                delay = RETRY_MIN;
            }
            match watched {
                Ok(()) => delay = RETRY_MIN,
                Err(error @ (Error::UnknownAccount(_) | Error::MissingCredentials)) => {
                    return error;
                }
                Err(error) => {
                    on_sync(Err(&error));
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(RETRY_MAX);
                }
            }
        }
    }

    /// One sync, then one push connection: returns when the server closes it. Syncs again
    /// once `connected`, as the server does not report what changed in between.
    pub(crate) async fn watch_once(
        &self,
        id: &AccountId,
        on_synced: &mut (dyn FnMut(Synced) + Send),
        connected: &mut bool,
    ) -> Result<(), Error> {
        self.sync_parts(id, on_synced).await?;

        let account = self.account(id)?;
        // Only mail has push so far; calendars are polled.
        if !account.uses("mail.store") {
            tokio::time::sleep(POLL_INTERVAL).await;
            return Ok(());
        }
        let mut provider = self
            .provider(&account.provider)?
            .start(self.http.clone(), &account)
            .await?;
        if provider.watches() {
            let heard = self
                .wait_for_news(id, provider, on_synced, connected)
                .await?;
            return match heard {
                Heard::Unsupported => self.poll_mail(&account, on_synced).await,
                _ => Ok(()),
            };
        }
        let Some(url) = provider.push_url().await? else {
            drop(provider);
            return self.poll_mail(&account, on_synced).await;
        };
        let request = HttpRequest {
            method: Method::Get,
            authorization: provider.authorization(&url)?,
            headers: Vec::new(),
            url,
            body: None,
        };

        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let mut parser = EventParser::default();
        let mut on_line = |line: &str| {
            let event = parser.line(line);
            // `None` stands for the connection itself.
            if event.is_some() || !std::mem::replace(connected, true) {
                let _ = events.send(event);
            }
        };
        let listen = self.http.listen(request, &mut on_line);
        tokio::pin!(listen);
        loop {
            tokio::select! {
                biased;
                Some(first) = received.recv() => {
                    if changed(&mut provider, first, &mut received).await? {
                        self.sync_parts(id, on_synced).await?;
                    }
                }
                status = &mut listen => {
                    if let Ok(first) = received.try_recv()
                        && changed(&mut provider, first, &mut received).await?
                    {
                        self.sync_parts(id, on_synced).await?;
                    }
                    return match status? {
                        200 => Ok(()),
                        401 | 403 => Err(Error::Unauthorized),
                        status => Err(Error::HttpStatus(status)),
                    };
                }
            }
        }
    }
}

impl<T: Transport> Core<T> {
    /// Looks for mail every minute until it is time to sync everything, which the caller does next.
    async fn poll_mail(
        &self,
        account: &Account,
        on_synced: &mut (dyn FnMut(Synced) + Send),
    ) -> Result<(), Error> {
        for _ in 1..MAIL_POLLS {
            tokio::time::sleep(MAIL_POLL_INTERVAL).await;
            let mut report = SyncReport::default();
            self.sync_mail(account, 0..MAX_MAIL_ROUNDS, on_synced, &mut report)
                .await?;
            if report != SyncReport::default() {
                on_synced(Synced::Mail);
            }
        }
        tokio::time::sleep(MAIL_POLL_INTERVAL).await;
        Ok(())
    }

    /// Syncs whenever the provider hears of news, and every five minutes besides: it may hear
    /// of the inbox only. Returns once the provider cannot listen (any more).
    async fn wait_for_news(
        &self,
        id: &AccountId,
        mut provider: Instance<T>,
        on_synced: &mut (dyn FnMut(Synced) + Send),
        connected: &mut bool,
    ) -> Result<Heard, Error> {
        let mut poll = tokio::time::interval(POLL_INTERVAL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick comes at once, and the caller has just synced.
        poll.tick().await;
        loop {
            let wait = provider.wait();
            tokio::pin!(wait);
            let news = loop {
                tokio::select! {
                    news = &mut wait => break news?,
                    _ = poll.tick() => {
                        self.sync_parts(id, on_synced).await?;
                    }
                }
            };
            match news {
                Heard::Nothing => continue,
                Heard::Unsupported => return Ok(news),
                Heard::Listening => *connected = true,
                Heard::Changed => {}
            }
            self.sync_parts(id, on_synced).await?;
            poll.reset();
        }
    }
}

/// Whether `first` or any event queued behind it calls for a sync: one covers them all.
async fn changed<T: Transport>(
    provider: &mut Instance<T>,
    first: Option<(String, String)>,
    queued: &mut tokio::sync::mpsc::UnboundedReceiver<Option<(String, String)>>,
) -> Result<bool, Error> {
    let mut changed = false;
    let mut next = Some(first);
    while let Some(event) = next {
        changed |= match event {
            Some((event, data)) => provider.is_change(&event, &data).await?,
            None => true,
        };
        next = queued.try_recv().ok();
    }
    Ok(changed)
}

/// Server-sent events, line by line (WHATWG HTML, "Server-sent events").
#[derive(Default)]
struct EventParser {
    event: String,
    data: String,
}

impl EventParser {
    /// Returns `(event, data)` when a blank line completes an event.
    fn line(&mut self, line: &str) -> Option<(String, String)> {
        if line.is_empty() {
            let event = std::mem::take(&mut self.event);
            let data = std::mem::take(&mut self.data);
            if data.is_empty() {
                return None;
            }
            let event = if event.is_empty() {
                "message".to_owned()
            } else {
                event
            };
            return Some((event, data));
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = value.to_owned(),
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_sent_events() {
        let mut parser = EventParser::default();
        let lines = [
            ": keep-alive",
            "event: state",
            "data: {\"a\":",
            "data: 1}",
            "",
            "",
            "data: plain",
            "",
        ];
        let events: Vec<_> = lines.iter().filter_map(|l| parser.line(l)).collect();

        assert_eq!(
            events,
            [
                ("state".to_owned(), "{\"a\":\n1}".to_owned()),
                ("message".to_owned(), "plain".to_owned())
            ]
        );
    }
}
