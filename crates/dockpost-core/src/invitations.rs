//! Invitations to meetings, answered from the message they came in
//! ([ADR 31](../../../docs/decisions/0031-invitations-are-answered-in-the-message-and-only-on-a-click.md)).

use dockpost_cache::Meeting;
use dockpost_model::{Account, AccountId, Event, EventTime, TimeZone, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::addons::{
    Answer, CalendarInstance, Found, Freshness, Instance, Outgoing, Served, store,
};
use crate::http::Transport;
use crate::ical::{Block, Item, Moment, Property, Zone, duration};
use crate::sync::calendar_window;
use crate::{Core, Error};

/// Far more than any meeting takes.
const MAX_SIZE: usize = 1 << 20;

/// What the user can do with an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Accepted,
    Tentative,
    Declined,
    /// Puts the event into the calendar and tells nobody.
    Added,
    /// Takes a cancelled meeting out of the calendar.
    Removed,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Tentative => "tentative",
            Self::Declined => "declined",
            Self::Added => "added",
            Self::Removed => "removed",
        }
    }

    fn read(name: &str) -> Option<Self> {
        serde_json::from_value(name.to_lowercase().into()).ok()
    }

    /// The answer providers know; none if it is between the user and the calendar.
    fn answer(self) -> Option<Answer> {
        match self {
            Self::Accepted => Some(Answer::Accepted),
            Self::Tentative => Some(Answer::Tentative),
            Self::Declined => Some(Answer::Declined),
            Self::Added | Self::Removed => None,
        }
    }
}

impl From<Answer> for Action {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Accepted => Self::Accepted,
            Answer::Tentative => Self::Tentative,
            Answer::Declined => Self::Declined,
            Answer::Removed => Self::Removed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    /// It asks for an answer.
    Request,
    /// An event to put into the calendar, such as of a ticket.
    Event,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    New,
    Changed,
    Outdated,
}

/// A `VCALENDAR` about one meeting, or about single occurrences of it.
pub(crate) struct Object {
    pub(crate) file: Block,
    pub(crate) zones: String,
}

impl Object {
    pub(crate) fn read(text: &str) -> Option<Self> {
        if text.len() > MAX_SIZE {
            return None;
        }
        let file = Block::parse(text.trim_start_matches('\u{feff}'))?;
        let zones = file.blocks("VTIMEZONE").map(Block::write).collect();
        let object = Self { file, zones };
        object.events().next()?;
        Some(object)
    }

    pub(crate) fn events(&self) -> impl Iterator<Item = &Block> {
        self.file.blocks("VEVENT")
    }

    /// The meeting as a whole, if the object is about that.
    pub(crate) fn whole(&self) -> Option<&Block> {
        self.events().find(|e| e.get("RECURRENCE-ID").is_none())
    }

    pub(crate) fn main(&self) -> &Block {
        let first = || self.events().next().expect("`read` checked it");
        self.whole().unwrap_or_else(first)
    }

    fn time(&self, event: &Block, name: &str) -> Option<Moment> {
        Moment::read(&event.get(name)?, &self.zones)
    }

    /// Which occurrence an event is about.
    pub(crate) fn occurrence(&self, event: &Block) -> Option<Moment> {
        self.time(event, "RECURRENCE-ID")
    }

    pub(crate) fn start(&self) -> Option<Moment> {
        self.time(self.main(), "DTSTART")
    }

    pub(crate) fn end(&self) -> Option<Moment> {
        let start = self.start()?;
        if let Some(end) = self.time(self.main(), "DTEND") {
            return Some(end);
        }
        let given = (self.main().get("DURATION")).and_then(|d| duration(d.value));
        let usual = if start.zone == Zone::Date { 86_400 } else { 0 };
        Some(Moment {
            key: start.key + given.unwrap_or(usual),
            zone: start.zone,
        })
    }

    /// The event here that `occurrence` is about, or the whole meeting for none.
    fn covering(&self, occurrence: Option<&Moment>) -> Option<&Block> {
        let Some(wanted) = occurrence else {
            return Some(self.main());
        };
        let own = |e: &&Block| self.occurrence(e).is_some_and(|o| o.same(wanted));
        self.events().find(own).or_else(|| {
            let whole = self.whole()?;
            let left_out = Moment::read_all(whole, "EXDATE", &self.zones);
            (!left_out.iter().any(|o| o.same(wanted))).then_some(whole)
        })
    }
}

pub(crate) fn sequence(event: &Block) -> u32 {
    event.text("SEQUENCE").trim().parse().unwrap_or(0)
}

/// Sorts as text the way versions of a meeting follow each other (RFC 5546, section 2.1.5).
fn version(event: &Block) -> String {
    format!("{:010}-{}", sequence(event), event.text("DTSTAMP"))
}

/// The address behind a guest or an organizer, in small letters.
pub(crate) fn address(property: &Property) -> Option<String> {
    let value = property.value.trim();
    let scheme = value.get(..7).filter(|s| s.eq_ignore_ascii_case("mailto:"));
    let address = scheme.map(|_| &value[7..]).or(property.param("EMAIL"))?;
    usable(address).then(|| address.to_lowercase())
}

/// Whether it can stand for an address wherever one is written.
pub(crate) fn usable(address: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "<>,;:\"".contains(c);
    let parts = address.split_once('@');
    parts.is_some_and(|(name, domain)| !name.is_empty() && !domain.is_empty())
        && !address.contains(odd)
}

/// The addresses that mean the user.
pub(crate) fn own_addresses(account: &Account, aliases: &[String]) -> Vec<String> {
    let mut own: Vec<String> = aliases.iter().map(|a| a.to_lowercase()).collect();
    own.push(account.name.to_lowercase());
    own
}

fn is_guest(line: &str, own: &[String]) -> bool {
    let property = Property::parse(line);
    property.name == "ATTENDEE" && address(&property).is_some_and(|a| own.contains(&a))
}

/// The guest line of someone with one of these addresses.
fn guest<'a>(event: &'a Block, own: &[String]) -> Option<Property<'a>> {
    event
        .properties()
        .find(|p| p.name == "ATTENDEE" && address(p).is_some_and(|a| own.contains(&a)))
}

pub(crate) fn answer_of(guest: &Property) -> Option<Action> {
    Action::read(guest.param("PARTSTAT")?).filter(|a| a.answer().is_some())
}

/// Writes the user's answer into an event.
fn set_answer(event: &mut Block, own: &[String], answer: Action) {
    for item in &mut event.items {
        if let Item::Line(line) = item
            && is_guest(line, own)
        {
            let partstat = answer.name().to_uppercase();
            let set = Property::parse(line).with("PARTSTAT", Some(&partstat));
            *line = Property::parse(&set).with("RSVP", None);
        }
    }
}

/// The answer as the organizer's calendar reads it (RFC 5546, section 3.2.3).
fn reply(asked: &Object, own: &[String], answer: Action, now: Timestamp) -> String {
    const KEPT: [&str; 9] = [
        "UID",
        "SEQUENCE",
        "RECURRENCE-ID",
        "ORGANIZER",
        "SUMMARY",
        "DTSTART",
        "DTEND",
        "DURATION",
        "RRULE",
    ];
    let lines = [
        "VERSION:2.0",
        "PRODID:-//Dockpost//Dockpost//EN",
        "METHOD:REPLY",
    ];
    let mut file = Block::new("VCALENDAR", lines.map(str::to_owned).to_vec());
    let zones = asked.file.blocks("VTIMEZONE").cloned();
    file.items.extend(zones.map(Item::Block));
    for event in asked.events().filter(|e| guest(e, own).is_some()) {
        let mut answered = Block::new("VEVENT", Vec::new());
        for item in &event.items {
            if let Item::Line(line) = item
                && (KEPT.contains(&Property::parse(line).name.as_str()) || is_guest(line, own))
            {
                answered.items.push(Item::Line(line.clone()));
            }
        }
        set_answer(&mut answered, own, answer);
        answered.add([format!("DTSTAMP:{}", now.strftime("%Y%m%dT%H%M%SZ"))]);
        file.items.push(Item::Block(answered));
    }
    file.write()
}

/// Keeps the server from answering for the user (RFC 6638, section 7.1).
fn keep_quiet(event: &mut Block) {
    for item in &mut event.items {
        if let Item::Line(line) = item
            && Property::parse(line).name == "ORGANIZER"
        {
            *line = Property::parse(line).with("SCHEDULE-AGENT", Some("CLIENT"));
        }
    }
}

/// An event as it goes into the user's calendar: what rings there is not the sender's to say.
fn own_copy(event: &Block) -> Block {
    let mut copy = event.clone();
    copy.items
        .retain(|item| !matches!(item, Item::Block(b) if b.name == "VALARM"));
    keep_quiet(&mut copy);
    copy
}

/// What the calendar holds after the events of `asked` went into `held`.
fn put_in(asked: &Object, held: Option<&Object>, own: &[String], answer: Option<Action>) -> String {
    let mut file = match held {
        Some(held) => held.file.clone(),
        None => {
            let mut file = asked.file.clone();
            file.remove(&["METHOD"]);
            file.items
                .retain(|item| !matches!(item, Item::Block(b) if b.name == "VEVENT"));
            file
        }
    };
    if let Some(held) = held {
        let known: Vec<String> = held
            .file
            .blocks("VTIMEZONE")
            .map(|z| z.text("TZID"))
            .collect();
        let missing = (asked.file.blocks("VTIMEZONE"))
            .filter(|z| !known.contains(&z.text("TZID")))
            .cloned()
            .map(Item::Block);
        let at = file.items.iter().position(|i| matches!(i, Item::Block(_)));
        let at = at.unwrap_or(file.items.len());
        file.items.splice(at..at, missing.collect::<Vec<_>>());
    }
    let zones: String = file.blocks("VTIMEZONE").map(Block::write).collect();
    let occurrence = |e: &Block| Moment::read(&e.get("RECURRENCE-ID")?, &zones);
    for event in asked.events() {
        let about = occurrence(event);
        let same = |e: &Block| match (&about, occurrence(e)) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same(&b),
            _ => false,
        };
        let mut copy = own_copy(event);
        if let Some(old) = file.blocks("VEVENT").find(|e| same(e)) {
            if version(old) >= version(event) {
                copy = own_copy(old);
            }
            // The user's own reminders stay.
            let alarms = old.blocks("VALARM").cloned().map(Item::Block);
            copy.items.extend(alarms);
        }
        let newer = sequence(&copy);
        file.items.retain(|item| match item {
            // A new version of the whole meeting replaces older changes to single occurrences.
            Item::Block(b) if b.name == "VEVENT" => {
                !same(b) && (about.is_some() || sequence(b) >= newer)
            }
            _ => true,
        });
        if let Some(about) = &about {
            for whole in file.blocks_mut("VEVENT") {
                let left_out = Moment::read_all(whole, "EXDATE", &zones);
                if left_out.iter().any(|o| o.same(about)) {
                    whole.remove(&["EXDATE"]);
                    let others = left_out.iter().filter(|o| !o.same(about));
                    whole.add(others.map(|o| o.write("EXDATE")).collect::<Vec<_>>());
                }
            }
        }
        if let Some(answer) = answer {
            set_answer(&mut copy, own, answer);
        }
        file.items.push(Item::Block(copy));
    }
    file.write()
}

/// What the calendar holds without what `asked` is about; `None` if nothing is left.
fn take_out(asked: &Object, held: &Object) -> Option<String> {
    if asked.whole().is_some() {
        return None;
    }
    let gone: Vec<Moment> = (asked.events())
        .filter_map(|e| asked.occurrence(e))
        .collect();
    let mut file = held.file.clone();
    for event in file.blocks_mut("VEVENT") {
        keep_quiet(event);
    }
    file.items.retain(|item| match item {
        Item::Block(b) if b.name == "VEVENT" => {
            let about = held.occurrence(b);
            !about.is_some_and(|a| gone.iter().any(|g| g.same(&a)))
        }
        _ => true,
    });
    for whole in file.blocks_mut("VEVENT") {
        let start = whole
            .get("DTSTART")
            .and_then(|p| Moment::read(&p, &held.zones));
        if let (None, Some(start)) = (whole.get("RECURRENCE-ID"), start) {
            let known = Moment::read_all(whole, "EXDATE", &held.zones);
            let new = gone.iter().filter(|g| !known.iter().any(|k| k.same(g)));
            let lines = new.map(|g| g.written_as(&start).write("EXDATE"));
            whole.add(lines.collect::<Vec<_>>());
        }
    }
    file.blocks("VEVENT").next()?;
    Some(file.write())
}

/// When an event starts and ends for someone in the zone `here`.
pub(crate) fn instants(time: &EventTime, here: &TimeZone) -> Option<(Timestamp, Timestamp)> {
    match time {
        EventTime::Timed { start, end } => Some((*start, *end)),
        EventTime::AllDay { start, end } => {
            let midnight = |day: &dockpost_model::Date| {
                Some(day.to_zoned_datetime(here.clone()).ok()?.timestamp())
            };
            Some((midnight(start)?, midnight(end)?))
        }
    }
}

/// How it repeats, as far as that can be said in a few words.
fn recurrence(event: &Block, zones: &str) -> Option<Value> {
    let rule = event.get("RRULE")?;
    let part = |name: &str| {
        let parts = rule.value.split(';').filter_map(|p| p.split_once('='));
        let mut found = parts.filter(|(n, _)| n.eq_ignore_ascii_case(name));
        found.next().map(|(_, value)| value)
    };
    let frequency = part("FREQ")?.to_lowercase();
    if !["daily", "weekly", "monthly", "yearly"].contains(&frequency.as_str()) {
        return None;
    }
    let until = part("UNTIL").and_then(|u| {
        let line = format!("UNTIL:{u}");
        let until = Moment::read(&Property::parse(&line), zones)?;
        let here = Property::parse("DTSTART");
        let start = event.get("DTSTART").unwrap_or(here);
        let until = Moment::read(&start, zones).map_or(until.clone(), |s| until.written_as(&s));
        Some(until.local().date().to_string())
    });
    Some(json!({
        "frequency": frequency,
        "interval": part("INTERVAL").and_then(|i| i.parse::<u32>().ok()).unwrap_or(1).max(1),
        "count": part("COUNT").and_then(|c| c.parse::<u32>().ok()),
        "until": until,
    }))
}

/// An invitation as views get it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct View {
    kind: Kind,
    state: State,
    title: String,
    location: String,
    organizer: Option<Value>,
    all_day: bool,
    start: String,
    end: String,
    recurrence: Option<Value>,
    /// What the user answered, on whichever device that is known of.
    answer: Option<Action>,
    /// What they can do now.
    actions: Vec<Action>,
    /// Whether it is in the calendar; null if there is none to put it into, or the server does.
    in_calendar: Option<bool>,
    /// Whether something else is in the calendar then; null if that is not known.
    busy: Option<bool>,
}

/// Everything about one invitation, for showing and for answering it.
struct Opened<T: Transport> {
    account: Account,
    provider: Instance<T>,
    asked: Object,
    uid: String,
    occurrence: Option<Moment>,
    own: Vec<String>,
    /// The server answers and keeps the calendar.
    served: bool,
    calendar: Option<OwnCalendar<T>>,
    known: Meeting,
    view: View,
}

/// Where the core puts accepted meetings.
pub(crate) struct OwnCalendar<T: Transport> {
    pub(crate) provider: CalendarInstance<T>,
    pub(crate) id: String,
    pub(crate) held: Option<Object>,
}

/// What an email has for the calendar, and who got it.
struct Part<T: Transport> {
    account: Account,
    provider: Instance<T>,
    asked: Object,
    aliases: Vec<String>,
    served: Option<Served>,
}

/// What the sender wants done with it, such as `REQUEST`.
fn method(object: &Object) -> String {
    object.file.text("METHOD").trim().to_uppercase()
}

fn key(occurrence: Option<&Moment>) -> String {
    occurrence.map_or_else(String::new, |o| o.key.to_string())
}

impl<T: Transport> Core<T> {
    /// The invitation in an email, or null. With `answers`, also what a guest answered to one of
    /// the user's.
    pub(crate) async fn invitation(
        &self,
        id: &AccountId,
        email: &str,
        answers: bool,
    ) -> Result<Value, Error> {
        let Some(sent) = self.calendar_part(id, email).await? else {
            return Ok(Value::Null);
        };
        if method(&sent.asked) == "REPLY" {
            if !answers {
                return Ok(Value::Null);
            }
            let from = self.cache().email(id, email)?;
            let (account, aliases) = (&sent.account, &sent.aliases);
            return self.guest_answer(account, from, &sent.asked, aliases).await;
        }
        let opened = self.open_invitation(id, sent).await?;
        Ok(opened.map_or(Value::Null, |o| {
            serde_json::to_value(o.view).expect("views always serialize")
        }))
    }

    /// What an email has for the calendar.
    async fn calendar_part(&self, id: &AccountId, email: &str) -> Result<Option<Part<T>>, Error> {
        let account = self.account(id)?;
        let mut provider = self.start(&account.id).await?;
        let Some(Found {
            data,
            aliases,
            served,
        }) = provider.invitation(email).await?
        else {
            return Ok(None);
        };
        Ok(Object::read(&data).map(|asked| Part {
            account,
            provider,
            asked,
            aliases,
            served,
        }))
    }

    async fn open_invitation(
        &self,
        id: &AccountId,
        part: Part<T>,
    ) -> Result<Option<Opened<T>>, Error> {
        let Part {
            account,
            provider,
            asked,
            aliases,
            served,
        } = part;
        let event = asked.main();
        let uid = event.get("UID").map_or("", |p| p.value.trim()).to_owned();
        let (Some(start), Some(end)) = (asked.start(), asked.end()) else {
            return Ok(None);
        };
        let method = method(&asked);
        let cancelled = event
            .text("STATUS")
            .trim()
            .eq_ignore_ascii_case("CANCELLED");
        let mut kind = match method.as_str() {
            _ if uid.is_empty() => return Ok(None),
            "CANCEL" => Kind::Cancelled,
            "REQUEST" | "PUBLISH" | "" if cancelled => Kind::Cancelled,
            "REQUEST" => Kind::Request,
            "PUBLISH" | "" => Kind::Event,
            _ => return Ok(None),
        };
        let occurrence = match asked.whole() {
            Some(_) => None,
            None => asked.occurrence(event),
        };

        let own = own_addresses(&account, &aliases);
        let organizer = event.get("ORGANIZER");
        let organizer_at = organizer.as_ref().and_then(address);
        let invited =
            guest(event, &own).is_some() && organizer_at.as_ref().is_some_and(|o| !own.contains(o));
        let may_answer = self.provider(&account.provider)?.answers_invitations()
            && (served.is_some() || invited);
        if kind == Kind::Request && !may_answer {
            kind = Kind::Event;
        }

        let calendar = match served {
            Some(_) => None,
            None => self.own_calendar(&account, &uid).await,
        };
        let held = calendar.as_ref().and_then(|c| c.held.as_ref());
        let covering = held.and_then(|h| h.covering(occurrence.as_ref()));
        let in_calendar = calendar.as_ref().map(|_| covering.is_some());

        // Whoever knows the UID of a meeting of others must not change it.
        let holder = held.and_then(|h| h.main().get("ORGANIZER").as_ref().and_then(address));
        let foreign = holder.is_some() && holder != organizer_at;

        let this = version(event);
        let known = self.cache().meeting(id, &uid, &key(occurrence.as_ref()))?;
        let mut known = known.unwrap_or_default();
        if known.latest < this && !foreign {
            known.latest.clone_from(&this);
            (self.cache()).put_meeting(id, &uid, &key(occurrence.as_ref()), &known)?;
        }
        let answered = known.answer.as_ref().map(|(_, version)| version);
        let newer = covering.is_some_and(|c| sequence(c) > sequence(event));
        let older = covering.is_some_and(|c| sequence(c) < sequence(event));
        let freshness = served.as_ref().map_or(Freshness::Unknown, |s| s.news);
        let state = if known.latest > this || newer || freshness == Freshness::Outdated {
            State::Outdated
        } else if answered.is_some_and(|a| *a < this) || older || freshness == Freshness::Changed {
            State::Changed
        } else {
            State::New
        };
        let here = known.answer.as_ref().and_then(|(a, _)| Action::read(a));
        let elsewhere = covering.and_then(|c| guest(c, &own).as_ref().and_then(answer_of));
        let answer = (served.as_ref().and_then(|s| s.answer.map(Action::from)))
            .or(here)
            .or(elsewhere);

        let can_remove = match in_calendar {
            Some(there) => there,
            None => served.is_some() && may_answer && answer != Some(Action::Removed),
        };
        let actions = match kind {
            _ if state == State::Outdated || foreign => Vec::new(),
            Kind::Request => vec![Action::Accepted, Action::Tentative, Action::Declined],
            Kind::Event if calendar.is_some() && (in_calendar == Some(false) || older) => {
                vec![Action::Added]
            }
            Kind::Cancelled if can_remove => vec![Action::Removed],
            _ => Vec::new(),
        };

        let here = TimeZone::system();
        let title = event.text("SUMMARY");
        let all_day = start.zone == Zone::Date;
        let text = |m: &Moment| match all_day {
            true => Some(m.local().date().to_string()),
            false => Some(m.instant(&here)?.to_string()),
        };
        let (Some(from), Some(to)) = (start.instant(&here), end.instant(&here)) else {
            return Ok(None);
        };
        let view = View {
            kind,
            state,
            busy: match kind {
                Kind::Cancelled => None,
                _ => self.busy_at(from, to, &title, &here)?,
            },
            title,
            location: event.text("LOCATION"),
            organizer: organizer.as_ref().and_then(|o| {
                let name = o.param("CN").filter(|n| !n.is_empty());
                Some(json!({ "name": name, "email": address(o)? }))
            }),
            all_day,
            start: text(&start).unwrap_or_default(),
            end: text(&end).unwrap_or_default(),
            recurrence: recurrence(event, &asked.zones),
            answer,
            actions,
            in_calendar,
        };
        Ok(Some(Opened {
            account,
            provider,
            uid,
            occurrence,
            own,
            served: served.is_some(),
            calendar,
            known,
            view,
            asked,
        }))
    }

    /// The account's calendar for meetings, and what it holds of this one. None if it has no
    /// calendar, or cannot be reached: the invitation shows all the same.
    pub(crate) async fn own_calendar(
        &self,
        account: &Account,
        uid: &str,
    ) -> Option<OwnCalendar<T>> {
        let provider = self.provider(&account.provider).ok()?;
        if !account.uses("calendar.store") || !provider.keeps_objects() {
            return None;
        }
        let calendars = self.cache().calendars(&account.id).ok()?;
        let mut writable = calendars.into_iter().filter(|c| !c.read_only);
        let first = writable.next()?;
        let id = match first.is_default {
            true => first.remote_id,
            false => writable.find(|c| c.is_default).unwrap_or(first).remote_id,
        };
        let mut provider = provider
            .start_calendar(self.http.clone(), account)
            .await
            .ok()?;
        let held = provider.object(uid).await.ok()?;
        let held = held.as_deref().and_then(Object::read);
        Some(OwnCalendar { provider, id, held })
    }

    /// Whether something else is in any calendar at that time.
    // ponytail: the meeting itself is known by its title, and of a series only the first counts.
    fn busy_at(
        &self,
        from: Timestamp,
        to: Timestamp,
        title: &str,
        here: &TimeZone,
    ) -> Result<Option<bool>, Error> {
        let window = calendar_window(Timestamp::now());
        let accounts = self.calendar_accounts()?;
        if accounts.is_empty()
            || from.as_millisecond() < window.start
            || to.as_millisecond() > window.end
        {
            return Ok(None);
        }
        let other = |e: &Event| {
            let overlaps = instants(&e.time, here).is_some_and(|(s, e)| s < to && e > from);
            e.busy && e.title != title && overlaps
        };
        for account in accounts {
            let events = self.cache().events_between(&account.id, from, to)?;
            if events.iter().any(other) {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    }

    /// Does what the user chose. The organizer hears of it first, then the calendar follows; if
    /// only that fails, the same answer again tries the calendar alone.
    pub(crate) async fn answer_invitation(
        &self,
        id: &AccountId,
        email: &str,
        action: Action,
    ) -> Result<Value, Error> {
        let gone = || Error::InvalidParams(format!("no invitation in {email}"));
        let part = self.calendar_part(id, email).await?.ok_or_else(gone)?;
        let mut opened = self.open_invitation(id, part).await?.ok_or_else(gone)?;
        if !opened.view.actions.contains(&action) {
            return Err(Error::InvalidParams(format!(
                "this invitation cannot be {}",
                action.name()
            )));
        }
        let this = version(opened.asked.main());
        let told = opened.known.answer == Some((action.name().to_owned(), this.clone()));
        let answer = match action {
            Action::Removed if opened.served => Some(Answer::Removed),
            _ => action.answer(),
        };
        if let Some(answer) = answer.filter(|_| !told || opened.served) {
            let now = Timestamp::now();
            let message = self.answer_message(&opened, email, action, &this)?;
            let reply = match opened.served {
                true => String::new(),
                false => reply(&opened.asked, &opened.own, action, now),
            };
            (opened.provider.answer(email, answer, &message, &reply)).await?;
        }
        if action != Action::Added {
            let known = Meeting {
                latest: opened.known.latest.clone(),
                answer: Some((action.name().to_owned(), this)),
                answered_at_ms: Timestamp::now().as_millisecond(),
            };
            let occurrence = key(opened.occurrence.as_ref());
            (self.cache()).put_meeting(id, &opened.uid, &occurrence, &known)?;
        }
        let error = match &mut opened.calendar {
            None => None,
            Some(calendar) => {
                let done = match action {
                    Action::Declined | Action::Removed => {
                        calendar.take_out(&opened.asked, &opened.uid).await
                    }
                    Action::Accepted | Action::Tentative | Action::Added => {
                        let held = calendar.held.as_ref();
                        let data = put_in(
                            &opened.asked,
                            held,
                            &opened.own,
                            Some(action).filter(|a| a.answer().is_some()),
                        );
                        let (provider, id) = (&mut calendar.provider, &calendar.id);
                        provider.put_object(id, &opened.uid, &data).await
                    }
                };
                done.err().map(|e| e.to_string())
            }
        };
        if opened.account.uses("calendar.store") && error.is_none() {
            // The next sync brings it otherwise.
            let _ = self.sync_calendars(&opened.account).await;
        }
        Ok(json!({ "calendarError": error }))
    }

    /// The mail that carries an answer, for people whose mail app knows no invitations.
    fn answer_message(
        &self,
        opened: &Opened<T>,
        email: &str,
        action: Action,
        version: &str,
    ) -> Result<Outgoing, Error> {
        let event = opened.asked.main();
        let organizer = event.get("ORGANIZER");
        let to = organizer.as_ref().and_then(address);
        let from = guest(event, &opened.own).as_ref().and_then(address);
        let from = from.unwrap_or_else(|| opened.account.name.clone());
        let name = self.identity(&opened.account.id)?.name;
        let verb = match action {
            Action::Accepted => "Accepted",
            Action::Tentative => "Maybe",
            _ => "Declined",
        };
        let title: Vec<String> = (event.text("SUMMARY").split_whitespace())
            .map(str::to_owned)
            .collect();
        let title = title.join(" ");
        let who = if name.is_empty() { &from } else { &name };
        // Every answer is one message, however often it is tried.
        let parts = [
            opened.uid.as_str(),
            &key(opened.occurrence.as_ref()),
            version,
            action.name(),
            &opened.known.answered_at_ms.to_string(),
            &from,
        ];
        let digest = Sha256::digest(parts.join("\n"));
        let token: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let domain = from.rsplit_once('@').map_or("dockpost.invalid", |(_, d)| d);
        Ok(Outgoing {
            message_id: format!("answer-{token}@{domain}"),
            to: to
                .map(|email| store::Address { name: None, email })
                .into_iter()
                .collect(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: format!("{verb}: {title}"),
            text: format!("{who} answered the invitation to \"{title}\": {verb}\n"),
            reply_to_email: Some(email.to_owned()),
            draft: None,
            from: Some(store::Address {
                name: Some(name).filter(|n| !n.is_empty()),
                email: from,
            }),
        })
    }
}

impl<T: Transport> OwnCalendar<T> {
    async fn take_out(&mut self, asked: &Object, uid: &str) -> Result<(), Error> {
        let Some(held) = &self.held else {
            return Ok(());
        };
        match take_out(asked, held) {
            Some(data) => self.provider.put_object(&self.id, uid, &data).await,
            None => self.provider.remove_object(uid).await,
        }
    }
}
