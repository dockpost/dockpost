//! The calendar functions add-on views call through the SDK, on top of the occurrences
//! providers sync within the window ([ADR 5](../../../docs/decisions/0005-calendar-events-sync-as-occurrences-in-a-window.md)).

use dockpost_cache::Cache;
use dockpost_model::{Account, AccountId, Calendar, Date, Event, EventTime, TimeZone, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::addons::{CalendarInstance, calendar};
use crate::guests::{Guest, Inviter, People};
use crate::http::Transport;
use crate::invitations::{Object, instants};
use crate::outbox::Recipient;
use crate::{Core, Error};

const CALENDARS: &str = "calendar.store";
/// The longest range one `calendar.events` call covers.
const MAX_RANGE_DAYS: i64 = 62;
/// Where the cache keeps up to when the user has been reminded, among the add-ons' values.
const REMINDED: (&str, &str) = ("dockpost", "reminded");
/// How old that may get while nothing is due, so that it is not written all the time.
const REMINDED_MS: i64 = 5 * 60_000;

/// An event the user is to be reminded of now.
pub struct Reminder {
    pub event: Event,
    /// The event as views get it.
    pub view: Value,
}

impl<T: Transport> Core<T> {
    pub(crate) async fn calendar_call(&self, method: &str, params: Value) -> Result<Value, Error> {
        let invalid = |e: serde_json::Error| Error::InvalidParams(format!("{method}: {e}"));
        match method {
            "calendar.calendars" => {
                let mut views = Vec::new();
                for account in self.calendar_accounts()? {
                    let reminders = self.provider(&account.provider)?.reminds();
                    let guests = self.inviter(&account)?.is_some();
                    let calendars = self.cache().calendars(&account.id)?;
                    views.extend(
                        calendars
                            .into_iter()
                            .map(|c| CalendarView::of(c, reminders, guests)),
                    );
                }
                Ok(to_value(views))
            }
            "calendar.events" => {
                let range: Range = serde_json::from_value(params).map_err(invalid)?;
                let (from, to) = range.parse()?;
                let mut events = Vec::new();
                for account in self.calendar_accounts()? {
                    events.extend(self.cache().events_between(&account.id, from, to)?);
                }
                events.sort_by_key(|e| start_key(&e.time));
                let cache = self.cache();
                let views = (events.into_iter())
                    .map(|event| EventView::of(event, &cache))
                    .collect::<Result<_, _>>()?;
                Ok(to_value(views))
            }
            "calendar.create" => {
                let mut params: Create = serde_json::from_value(params).map_err(invalid)?;
                let account = self.calendar_account(&params.account)?;
                let reminders = params.event.reminders.take();
                let guests = params.event.guests.take().filter(|g| !g.is_empty());
                let invited = (guests.map(|g| self.invited(&account, g))).transpose()?;
                let details = params.event.into_wit()?;
                let mut provider = self
                    .provider(&account.provider)?
                    .start_calendar(self.http.clone(), &account)
                    .await?;
                let id = provider
                    .create(&details, reminders.as_deref(), invited.as_ref())
                    .await?;
                if invited.is_some() && self.inviter(&account)? == Some(Inviter::Core) {
                    let after = provider.object_of(&id).await?;
                    self.tell_guests(&account, None, after.as_deref()).await?;
                }
                self.sync_calendars(&account).await?;
                Ok(serde_json::json!({ "id": id }))
            }
            "calendar.update" => {
                let mut params: Update = serde_json::from_value(params).map_err(invalid)?;
                let account = self.calendar_account(&params.account)?;
                let reminders = params.event.reminders.take();
                let guests = params.event.guests.take();
                let invited = (guests.map(|g| self.invited(&account, g))).transpose()?;
                let scope = params.scope.into();
                if invited.is_some() {
                    let people = self.people(&account.id, &params.id)?;
                    if people.is_some_and(|p| !p.own) {
                        return Err(Error::InvalidParams(
                            "only its organizer can invite guests to a meeting".into(),
                        ));
                    }
                    let event = self.cache().event(&account.id, &params.id)?;
                    if scope == calendar::Scope::Occurrence
                        && event.is_some_and(|e| e.series.is_some())
                    {
                        return Err(Error::InvalidParams(
                            "a series has the same guests each time: change them with its scope"
                                .into(),
                        ));
                    }
                }
                let details = params.event.into_wit()?;
                let mut provider = self
                    .provider(&account.provider)?
                    .start_calendar(self.http.clone(), &account)
                    .await?;
                let before = self
                    .told_of(&account, &mut provider, &params.id, invited.is_some())
                    .await?;
                provider
                    .update(
                        &params.id,
                        &details,
                        reminders.as_deref(),
                        invited.as_ref(),
                        scope,
                    )
                    .await?;
                self.tell_change(&account, &mut provider, before).await?;
                self.sync_calendars(&account).await?;
                Ok(Value::Null)
            }
            "calendar.remove" => {
                let params: Remove = serde_json::from_value(params).map_err(invalid)?;
                let account = self.calendar_account(&params.account)?;
                let mut provider = self
                    .provider(&account.provider)?
                    .start_calendar(self.http.clone(), &account)
                    .await?;
                let before = self
                    .told_of(&account, &mut provider, &params.id, false)
                    .await?;
                provider.remove(&params.id, params.scope.into()).await?;
                self.tell_change(&account, &mut provider, before).await?;
                self.sync_calendars(&account).await?;
                Ok(Value::Null)
            }
            _ => Err(Error::UnknownMethod(method.to_owned())),
        }
    }

    /// The object of an event whose guests the core has to tell of a change, before it happens.
    async fn told_of(
        &self,
        account: &Account,
        provider: &mut CalendarInstance<T>,
        event: &str,
        invites: bool,
    ) -> Result<Option<String>, Error> {
        let has_guests = || Ok::<_, Error>(self.people(&account.id, event)?.is_some_and(|p| p.own));
        if self.inviter(account)? != Some(Inviter::Core) || !(invites || has_guests()?) {
            return Ok(None);
        }
        provider.object_of(event).await
    }

    async fn tell_change(
        &self,
        account: &Account,
        provider: &mut CalendarInstance<T>,
        before: Option<String>,
    ) -> Result<(), Error> {
        let Some(before) = before else {
            return Ok(());
        };
        let uid = Object::read(&before).map(|o| o.main().text("UID"));
        let Some(uid) = uid.filter(|uid| !uid.is_empty()) else {
            return Ok(());
        };
        let after = provider.object(&uid).await?;
        self.tell_guests(account, Some(&before), after.as_deref())
            .await
    }

    /// The events with a reminder that came since the last call, unless they are over; all-day
    /// ones start at midnight in `here`. `since` is where the last call stopped.
    // ponytail: a reminder whose time has passed when its event arrives here never shows.
    pub fn due_reminders(
        &self,
        since: &mut Option<Timestamp>,
        now: Timestamp,
        here: &TimeZone,
    ) -> Result<Vec<Reminder>, Error> {
        let accounts = self.calendar_accounts()?;
        let cache = self.cache();
        let kept = (cache.addon_value(REMINDED.0, REMINDED.1)?)
            .and_then(|ms| Timestamp::from_millisecond(ms.parse().ok()?).ok());
        // Nothing is due at the very first look, or after the clock went back.
        let from = since.or(kept).filter(|from| *from <= now).unwrap_or(now);
        *since = Some(now);
        let mut due = Vec::new();
        for account in accounts {
            for event in cache.events_reminding(&account.id, from, now)? {
                let Some((start, end)) = instants(&event.time, here) else {
                    continue;
                };
                let comes = |minutes: u32| start.as_millisecond() - i64::from(minutes) * 60_000;
                let since = from.as_millisecond() + 1..=now.as_millisecond();
                let minutes = cache.reminders(&account.id, &event.remote_id)?;
                // One without a length is over as soon as it starts.
                if end.max(start) >= now && minutes.into_iter().any(|m| since.contains(&comes(m))) {
                    let view = EventView::of(event.clone(), &cache)?;
                    let view = serde_json::to_value(view).expect("views always serialize");
                    due.push(Reminder { event, view });
                }
            }
        }
        if !due.is_empty()
            || kept.is_none_or(|kept| {
                (now.as_millisecond() - kept.as_millisecond()).abs() > REMINDED_MS
            })
        {
            let now = now.as_millisecond().to_string();
            cache.set_addon_value(REMINDED.0, REMINDED.1, Some(&now))?;
        }
        Ok(due)
    }

    pub(crate) fn calendar_accounts(&self) -> Result<Vec<Account>, Error> {
        Ok(self
            .accounts()?
            .into_iter()
            .filter(|a| a.uses(CALENDARS))
            .filter(|a| {
                self.provider(&a.provider)
                    .is_ok_and(|p| p.serves_calendars())
            })
            .collect())
    }

    fn calendar_account(&self, id: &str) -> Result<Account, Error> {
        let account = self.account(&AccountId(id.to_owned()))?;
        if !account.uses(CALENDARS) || !self.provider(&account.provider)?.serves_calendars() {
            return Err(Error::InvalidParams(format!(
                "{id} has no calendars in use"
            )));
        }
        Ok(account)
    }
}

fn to_value<V: Serialize>(views: Vec<V>) -> Value {
    serde_json::to_value(views).expect("views always serialize")
}

/// Where an event starts, for sorting: all-day events first on their day.
fn start_key(time: &EventTime) -> i64 {
    match time {
        EventTime::AllDay { start, .. } => start
            .to_zoned_datetime(dockpost_model::TimeZone::UTC)
            .map_or(0, |z| z.timestamp().as_millisecond()),
        EventTime::Timed { start, .. } => start.as_millisecond(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CalendarView {
    account: String,
    id: String,
    name: String,
    color: Option<String>,
    is_default: bool,
    read_only: bool,
    /// Whether its events can have reminders.
    reminders: bool,
    /// Whether its events can have guests.
    guests: bool,
}

impl CalendarView {
    fn of(c: Calendar, reminders: bool, guests: bool) -> Self {
        Self {
            account: c.account.0,
            id: c.remote_id,
            name: c.name,
            color: c.color,
            is_default: c.is_default,
            read_only: c.read_only,
            reminders,
            guests,
        }
    }
}

/// Times as text: an instant (RFC 3339, UTC) for timed events, a date for all-day ones.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventView {
    account: String,
    id: String,
    calendar: String,
    series: Option<String>,
    title: String,
    location: String,
    description: String,
    all_day: bool,
    start: String,
    end: String,
    time_zone: Option<String>,
    busy: bool,
    /// Minutes before the start.
    reminders: Vec<u32>,
    organizer: Option<Recipient>,
    /// Whether the user may change it for everybody: false for a meeting of someone else.
    is_organizer: bool,
    guests: Vec<Guest>,
}

impl EventView {
    pub(crate) fn of(e: Event, cache: &Cache) -> Result<Self, Error> {
        let reminders = cache.reminders(&e.account, &e.remote_id)?;
        let people: Option<People> = cache
            .event_meeting(&e.account, &e.remote_id)?
            .and_then(|stored| serde_json::from_str(&stored).ok());
        let is_organizer = people.as_ref().is_none_or(|p| p.own);
        let (organizer, guests) = people.map(|p| (p.organizer, p.guests)).unwrap_or_default();
        let (all_day, start, end) = match e.time {
            EventTime::AllDay { start, end } => (true, start.to_string(), end.to_string()),
            EventTime::Timed { start, end } => (false, start.to_string(), end.to_string()),
        };
        Ok(Self {
            account: e.account.0,
            id: e.remote_id,
            calendar: e.calendar,
            series: e.series,
            title: e.title,
            location: e.location,
            description: e.description,
            all_day,
            start,
            end,
            time_zone: e.time_zone,
            busy: e.busy,
            reminders,
            organizer,
            is_organizer,
            guests,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    from: String,
    to: String,
}

impl Range {
    fn parse(&self) -> Result<(Timestamp, Timestamp), Error> {
        let instant = |text: &str| {
            text.parse::<Timestamp>()
                .map_err(|_| Error::InvalidParams(format!("calendar.events: {text} is no instant")))
        };
        let (from, to) = (instant(&self.from)?, instant(&self.to)?);
        let days = (to.as_millisecond() - from.as_millisecond()) / 86_400_000;
        if !(0..=MAX_RANGE_DAYS).contains(&days) {
            return Err(Error::InvalidParams(format!(
                "calendar.events covers 0 to {MAX_RANGE_DAYS} days"
            )));
        }
        Ok((from, to))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Details {
    calendar: String,
    title: String,
    #[serde(default)]
    location: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    all_day: bool,
    start: String,
    end: String,
    time_zone: Option<String>,
    #[serde(default = "busy")]
    busy: bool,
    recurrence: Option<Recurrence>,
    /// Left out, they stay as they are, or as the server would have them.
    reminders: Option<Vec<u32>>,
    /// Left out, they stay as they are.
    guests: Option<Vec<Recipient>>,
}

fn busy() -> bool {
    true
}

impl Details {
    fn into_wit(self) -> Result<calendar::Details, Error> {
        let invalid = |what: &str| Error::InvalidParams(format!("calendar event: {what}"));
        let time = if self.all_day {
            let date = |text: &str| {
                text.parse::<Date>()
                    .map_err(|_| invalid("a date such as 2026-12-24"))
            };
            let (start, end) = (date(&self.start)?, date(&self.end)?);
            if end <= start {
                return Err(invalid("it ends after the day it starts"));
            }
            EventTime::AllDay { start, end }
        } else {
            let instant = |text: &str| {
                text.parse::<Timestamp>()
                    .map_err(|_| invalid("an instant such as 2026-12-24T09:00:00Z"))
            };
            let (start, end) = (instant(&self.start)?, instant(&self.end)?);
            if end < start {
                return Err(invalid("it ends after it starts"));
            }
            EventTime::Timed { start, end }
        };
        Ok(calendar::Details {
            calendar: self.calendar,
            title: self.title,
            location: self.location,
            description: self.description,
            time: calendar::Time::from_model(time),
            time_zone: self.time_zone,
            busy: self.busy,
            recurrence: self.recurrence.map(Recurrence::into_wit).transpose()?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recurrence {
    frequency: Frequency,
    #[serde(default = "every")]
    interval: u32,
    until: Option<String>,
    count: Option<u32>,
}

fn every() -> u32 {
    1
}

impl Recurrence {
    fn into_wit(self) -> Result<calendar::Recurrence, Error> {
        if self.interval == 0 {
            return Err(Error::InvalidParams(
                "a recurrence interval is at least 1".into(),
            ));
        }
        if let Some(until) = &self.until
            && until.parse::<Date>().is_err()
        {
            return Err(Error::InvalidParams(format!("{until} is no date")));
        }
        Ok(calendar::Recurrence {
            frequency: match self.frequency {
                Frequency::Daily => calendar::Frequency::Daily,
                Frequency::Weekly => calendar::Frequency::Weekly,
                Frequency::Monthly => calendar::Frequency::Monthly,
                Frequency::Yearly => calendar::Frequency::Yearly,
            },
            interval: self.interval,
            until: self.until,
            count: self.count,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Frequency {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Scope {
    #[default]
    Occurrence,
    Series,
}

impl From<Scope> for calendar::Scope {
    fn from(scope: Scope) -> Self {
        match scope {
            Scope::Occurrence => calendar::Scope::Occurrence,
            Scope::Series => calendar::Scope::Series,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    account: String,
    event: Details,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    account: String,
    id: String,
    event: Details,
    #[serde(default)]
    scope: Scope,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove {
    account: String,
    id: String,
    #[serde(default)]
    scope: Scope,
}
