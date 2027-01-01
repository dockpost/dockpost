//! Guests of the user's own events. Where the server does not invite them, the core writes the
//! mails to them and takes in their answers
//! ([ADR 32](../../../docs/decisions/0032-the-server-invites-guests-and-dockpost-only-where-it-does-not.md)).

use dockpost_model::{Account, AccountId, Email, TimeZone, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::addons::guests::{Invited, Meeting, Person, Response};
use crate::http::Transport;
use crate::ical::{Block, Item, Moment, Property, Zone};
use crate::invitations::{Object, address, answer_of, own_addresses, sequence, usable};
use crate::outbox::{Message, Recipient};
use crate::{Core, Error};

/// The collection whose sync state says whether the server invites guests.
pub(crate) const INVITES: &str = "CalendarInvites";
/// More than a meeting has, and few enough that no add-on writes to the whole world at once.
const MAX_GUESTS: usize = 100;
/// The answer a guest's line holds came then, so that an older one opened later does not count.
const ANSWERED: &str = "X-DOCKPOST-ANSWERED";

/// Who writes to the guests of an account's events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inviter {
    Server,
    Core,
}

/// The people of an event, as the cache keeps them and views get them.
#[derive(Serialize, Deserialize)]
pub(crate) struct People {
    pub(crate) organizer: Option<Recipient>,
    pub(crate) own: bool,
    pub(crate) guests: Vec<Guest>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Guest {
    name: Option<String>,
    email: String,
    response: String,
}

/// What a provider says about guests, for the cache.
pub(crate) fn stored(meetings: Vec<Meeting>) -> Vec<(String, String)> {
    let people = |meeting: Meeting| People {
        organizer: meeting.organizer.map(|o| Recipient {
            name: o.name,
            email: o.email,
        }),
        own: meeting.mine,
        guests: (meeting.guests.into_iter())
            .map(|guest| Guest {
                name: guest.person.name.filter(|n| !n.is_empty()),
                email: guest.person.email,
                response: match guest.response {
                    Response::None => "none",
                    Response::Accepted => "accepted",
                    Response::Tentative => "tentative",
                    Response::Declined => "declined",
                }
                .to_owned(),
            })
            .collect(),
    };
    let meetings = meetings.into_iter().map(|meeting| {
        let event = meeting.event.clone();
        let people = serde_json::to_string(&people(meeting)).expect("people always serialize");
        (event, people)
    });
    meetings.collect()
}

/// One mail to guests.
#[derive(Debug, PartialEq, Eq)]
struct Letter {
    to: Vec<String>,
    subject: &'static str,
    /// What it says before the name of the event.
    says: &'static str,
    data: String,
}

/// The people invited in an object, apart from the user.
fn guests(object: &Object, own: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for event in object.events() {
        for guest in event.properties().filter(|p| p.name == "ATTENDEE") {
            if let Some(email) = address(&guest)
                && !own.contains(&email)
                && !found.contains(&email)
            {
                found.push(email);
            }
        }
    }
    found
}

fn organized_by(object: &Object, own: &[String]) -> bool {
    let organizer = object.main().get("ORGANIZER");
    (organizer.as_ref().and_then(address)).is_some_and(|o| own.contains(&o))
}

/// What guests see of an event: another one of these is worth a mail.
fn seen(event: &Block) -> Vec<String> {
    const SEEN: [&str; 9] = [
        "DTSTART",
        "DTEND",
        "DURATION",
        "RRULE",
        "RDATE",
        "SUMMARY",
        "LOCATION",
        "DESCRIPTION",
        "STATUS",
    ];
    let mut lines: Vec<String> = (event.properties())
        .filter(|p| SEEN.contains(&p.name.as_str()) && !p.value.trim().is_empty())
        .map(|p| format!("{}:{}:{}", p.name, p.param("TZID").unwrap_or(""), p.value))
        .collect();
    lines.sort_unstable();
    lines
}

/// An event as it goes to guests: the user's reminders and what servers and Dockpost note stay here.
fn sent(event: &Block, now: Timestamp) -> Block {
    let mut event = event.clone();
    event
        .items
        .retain(|item| !matches!(item, Item::Block(b) if b.name == "VALARM"));
    for item in &mut event.items {
        let Item::Line(line) = item else { continue };
        if matches!(
            Property::parse(line).name.as_str(),
            "ATTENDEE" | "ORGANIZER"
        ) {
            for param in ["SCHEDULE-AGENT", "SCHEDULE-STATUS", ANSWERED] {
                *line = Property::parse(line).with(param, None);
            }
        }
    }
    event.remove(&["DTSTAMP"]);
    event.add([format!("DTSTAMP:{}", now.strftime("%Y%m%dT%H%M%SZ"))]);
    event
}

fn cancelled(event: &Block, sequence: u32, to: &[String], now: Timestamp) -> Block {
    let mut event = sent(event, now);
    event.items.retain(|item| match item {
        Item::Line(line) => {
            let property = Property::parse(line);
            property.name != "ATTENDEE" || address(&property).is_some_and(|a| to.contains(&a))
        }
        Item::Block(_) => true,
    });
    event.remove(&["STATUS", "SEQUENCE"]);
    event.add([
        "STATUS:CANCELLED".to_owned(),
        format!("SEQUENCE:{sequence}"),
    ]);
    event
}

fn file(object: &Object, method: &str, events: Vec<Block>) -> String {
    let lines = [
        "VERSION:2.0",
        "PRODID:-//Dockpost//Dockpost//EN",
        &format!("METHOD:{method}"),
    ];
    let mut file = Block::new("VCALENDAR", lines.map(str::to_owned).to_vec());
    let zones = object.file.blocks("VTIMEZONE").cloned();
    file.items.extend(zones.chain(events).map(Item::Block));
    file.write()
}

/// The mails that tell guests what became of a meeting of the user's (RFC 5546, section 3.2).
fn letters(
    before: Option<&Object>,
    after: Option<&Object>,
    own: &[String],
    now: Timestamp,
) -> Vec<Letter> {
    let mine = |object: &&Object| organized_by(object, own);
    let (was, is) = (before.filter(mine), after.filter(mine));
    let invited = is.map(|o| guests(o, own)).unwrap_or_default();
    let mut letters = Vec::new();
    let mut add = |to: Vec<String>, subject, says, data| {
        if !to.is_empty() {
            letters.push(Letter {
                to,
                subject,
                says,
                data,
            });
        }
    };

    let known = was.map(|o| guests(o, own)).unwrap_or_default();
    if let Some(was) = was {
        let gone: Vec<String> = (known.iter())
            .filter(|g| !invited.contains(g))
            .cloned()
            .collect();
        let latest = is.or(Some(was)).map_or(0, |o| sequence(o.main()));
        let whole = match was.whole() {
            Some(whole) => vec![whole],
            None => was.events().collect(),
        };
        let events = whole
            .iter()
            .map(|e| cancelled(e, latest.max(sequence(e)) + 1, &gone, now));
        let data = file(was, "CANCEL", events.collect());
        let says = match is {
            Some(_) => "no longer needs you at",
            None => "cancelled",
        };
        add(gone, "Cancelled", says, data);
    }
    let Some(is) = is else {
        return letters;
    };

    let all = || file(is, "REQUEST", is.events().map(|e| sent(e, now)).collect());
    let (stay, new): (Vec<String>, Vec<String>) =
        invited.into_iter().partition(|g| known.contains(g));
    add(new, "Invitation", "invites you to", all());
    let Some(was) = was else {
        return letters;
    };
    if is.whole().map(seen) != was.whole().map(seen) {
        add(stay, "Changed", "changed", all());
        return letters;
    }
    // Only single occurrences changed: many calendars take these in one by one only.
    let same = |event: &Block, other: &Object| {
        let about = is.occurrence(event);
        let found = other
            .events()
            .find(|e| match (&about, other.occurrence(e)) {
                (Some(a), Some(b)) => a.same(&b),
                _ => false,
            });
        found.cloned()
    };
    for event in is.events().filter(|e| is.occurrence(e).is_some()) {
        if same(event, was).map(|e| seen(&e)) != Some(seen(event)) {
            let data = file(is, "REQUEST", vec![sent(event, now)]);
            add(stay.clone(), "Changed", "changed", data);
        }
    }
    if let (Some(whole), Some(before), Some(start)) = (is.whole(), was.whole(), is.start()) {
        let left_out = Moment::read_all(before, "EXDATE", &was.zones);
        let length = is.end().map_or(0, |end| end.key - start.key);
        for gone in Moment::read_all(whole, "EXDATE", &is.zones) {
            if left_out.iter().any(|o| o.same(&gone)) {
                continue;
            }
            let gone = gone.written_as(&start);
            let end = Moment {
                key: gone.key + length,
                zone: gone.zone.clone(),
            };
            let old = was
                .events()
                .find(|e| was.occurrence(e).is_some_and(|o| o.same(&gone)));
            let sequence = sequence(whole).max(old.map_or(0, |e| sequence(e) + 1));
            let mut event = cancelled(whole, sequence, &stay, now);
            event.remove(&["RRULE", "RDATE", "EXDATE", "DTSTART", "DTEND", "DURATION"]);
            event.add([
                gone.write("RECURRENCE-ID"),
                gone.write("DTSTART"),
                end.write("DTEND"),
            ]);
            let data = file(is, "CANCEL", vec![event]);
            add(stay.clone(), "Cancelled", "cancelled", data);
        }
    }
    letters
}

/// When an event is, for people whose mail app knows no invitations.
fn when(object: &Object) -> String {
    let (Some(start), Some(end)) = (object.start(), object.end()) else {
        return String::new();
    };
    let day = |m: &Moment| m.local().strftime("%A, %-d %B %Y").to_string();
    if start.zone == Zone::Date {
        let last = Moment {
            key: end.key - 86_400,
            zone: Zone::Date,
        };
        return match last.key > start.key {
            true => format!("{} to {}", day(&start), day(&last)),
            false => day(&start),
        };
    }
    let clock = |m: &Moment| m.local().strftime("%H:%M").to_string();
    let until = match start.local().date() == end.local().date() {
        true => clock(&end),
        false => format!("{}, {}", day(&end), clock(&end)),
    };
    let zone = match &start.zone {
        Zone::In(tz, name) => format!(" ({})", tz.iana_name().unwrap_or(name)),
        Zone::Utc => " (UTC)".to_owned(),
        _ => String::new(),
    };
    format!("{}, {} to {until}{zone}", day(&start), clock(&start))
}

/// The mail around a letter's data.
fn message(letter: &Letter, organizer: &str) -> Message {
    let object = Object::read(&letter.data).expect("letters hold events");
    let event = object.main();
    let line = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = line(event.text("SUMMARY"));
    let mut text = format!(
        "{organizer} {} \"{title}\".\n\nWhen: {}\n",
        letter.says,
        when(&object)
    );
    if event.get("RRULE").is_some() {
        text.push_str("It repeats.\n");
    }
    let place = line(event.text("LOCATION"));
    if !place.is_empty() {
        text.push_str(&format!("Where: {place}\n"));
    }
    let description = event.text("DESCRIPTION");
    if letter.subject != "Cancelled" && !description.trim().is_empty() {
        text.push_str(&format!("\n{}\n", description.trim()));
    }
    Message {
        to: (letter.to.iter())
            .map(|email| Recipient {
                name: None,
                email: email.clone(),
            })
            .collect(),
        subject: format!("{}: {title}", letter.subject),
        text,
        ..Message::default()
    }
}

/// How a guest's answer relates to the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Standing {
    /// It stands on the event.
    Noted,
    /// The event or a newer answer came after it.
    Outdated,
    /// Somebody else sent it than the guest it names, or that one is no guest.
    Doubtful,
    /// The server takes care of it, or the event is not here.
    Unknown,
}

/// Puts the answer in `reply` into `held`; the new object if that changes it.
fn take_in(
    reply: &Object,
    held: &Object,
    own: &[String],
    senders: &[String],
) -> (Standing, Option<String>) {
    let event = reply.main();
    let Some((guest, line)) = responder(reply) else {
        return (Standing::Unknown, None);
    };
    if !organized_by(held, own) {
        return (Standing::Unknown, None);
    }
    if !senders.contains(&guest) || !guests(held, own).contains(&guest) {
        return (Standing::Doubtful, None);
    }
    let partstat = line.param("PARTSTAT").unwrap_or_default().to_uppercase();
    let stamp = event.text("DTSTAMP").trim().to_owned();
    let about = match reply.whole() {
        Some(_) => None,
        None => reply.occurrence(event),
    };
    let mut file = held.file.clone();
    let (mut found, mut changed, mut outdated) = (false, false, false);
    for block in file.blocks_mut("VEVENT") {
        let here = held.occurrence(block);
        // An answer to the whole meeting is one to each occurrence, too.
        // ponytail: one to an occurrence that the calendar has not singled out is only shown.
        if let Some(about) = &about
            && !here.is_some_and(|h| h.same(about))
        {
            continue;
        }
        if sequence(event) < sequence(block) {
            found = true;
            outdated = true;
            continue;
        }
        for item in &mut block.items {
            let Item::Line(text) = item else { continue };
            let property = Property::parse(text);
            if property.name != "ATTENDEE" || address(&property).as_ref() != Some(&guest) {
                continue;
            }
            found = true;
            let before = property.param(ANSWERED).unwrap_or_default().to_owned();
            if before > stamp {
                outdated = true;
            } else if before < stamp {
                let mut set = property.with("PARTSTAT", Some(&partstat));
                for (param, value) in [("RSVP", None), (ANSWERED, Some(stamp.as_str()))] {
                    set = Property::parse(&set).with(param, value);
                }
                *text = set;
                changed = true;
            }
        }
    }
    let noted = match (found, outdated && !changed) {
        (false, _) => Standing::Unknown,
        (true, true) => Standing::Outdated,
        (true, false) => Standing::Noted,
    };
    (noted, changed.then(|| file.write()))
}

/// The guest whose answer an object of the method `REPLY` is.
fn responder(reply: &Object) -> Option<(String, Property<'_>)> {
    let guest = reply.main().properties().find(|p| p.name == "ATTENDEE")?;
    answer_of(&guest)?;
    Some((address(&guest)?, guest))
}

impl<T: Transport> Core<T> {
    /// Who would write to the guests of this account's events; none if they can have no guests.
    pub(crate) fn inviter(&self, account: &Account) -> Result<Option<Inviter>, Error> {
        let provider = self.provider(&account.provider)?;
        if !provider.has_guests() || !account.name.contains('@') {
            return Ok(None);
        }
        let state = self.cache().sync_state(&account.id, INVITES)?;
        let sends =
            account.uses("mail.store") && provider.sends_meetings() && provider.keeps_objects();
        Ok(match state.as_deref() {
            Some("true") => Some(Inviter::Server),
            Some("false") if sends => Some(Inviter::Core),
            _ => None,
        })
    }

    pub(crate) fn people(&self, id: &AccountId, event: &str) -> Result<Option<People>, Error> {
        let stored = self.cache().event_meeting(id, event)?;
        Ok(stored.and_then(|s| serde_json::from_str(&s).ok()))
    }

    /// Checks the guests a view names, and adds who invites them.
    pub(crate) fn invited(
        &self,
        account: &Account,
        guests: Vec<Recipient>,
    ) -> Result<Invited, Error> {
        let invalid = |what: String| Error::InvalidParams(format!("calendar event: {what}"));
        if self.inviter(account)?.is_none() {
            return Err(invalid("this account's events have no guests".into()));
        }
        let organizer = Person {
            name: Some(self.identity(&account.id)?.name).filter(|n| !n.is_empty()),
            email: account.name.clone(),
        };
        let mut known = vec![account.name.to_lowercase()];
        let mut people = Vec::new();
        for guest in guests {
            let email = guest.email.trim().to_owned();
            if !usable(&email) {
                return Err(invalid(format!("{email} is no address")));
            }
            if known.contains(&email.to_lowercase()) {
                continue;
            }
            known.push(email.to_lowercase());
            let clean = |name: String| name.replace(|c: char| c.is_control() || c == '"', " ");
            let name = guest.name.map(|n| clean(n).trim().to_owned());
            people.push(Person {
                name: name.filter(|n| !n.is_empty()),
                email,
            });
        }
        if people.len() > MAX_GUESTS {
            return Err(invalid(format!("at most {MAX_GUESTS} guests")));
        }
        Ok(Invited {
            organizer,
            guests: people,
        })
    }

    /// Puts the mails to the guests into the outbox, which sends them now or once it can. What a
    /// server refuses waits there for the user, like any other message.
    pub(crate) async fn tell_guests(
        &self,
        account: &Account,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Result<(), Error> {
        let (before, after) = (before.and_then(Object::read), after.and_then(Object::read));
        let own = own_addresses(account, &[]);
        let letters = letters(before.as_ref(), after.as_ref(), &own, Timestamp::now());
        if letters.is_empty() {
            return Ok(());
        }
        let name = self.identity(&account.id)?.name;
        let organizer = if name.is_empty() {
            &account.name
        } else {
            &name
        };
        for letter in letters {
            self.enqueue_meeting(account, message(&letter, organizer), letter.data)?;
        }
        let _ = self.flush_now(&account.id).await;
        Ok(())
    }

    /// A guest's answer in an email: who answered what. If the core looks after the guests, it
    /// goes onto the event, too.
    pub(crate) async fn guest_answer(
        &self,
        account: &Account,
        email: Option<Email>,
        reply: &Object,
        aliases: &[String],
    ) -> Result<Value, Error> {
        let Some((guest, line)) = responder(reply) else {
            return Ok(Value::Null);
        };
        let own = own_addresses(account, aliases);
        let uid = reply.main().text("UID").trim().to_owned();
        let mut noted = Standing::Unknown;
        let mut title = reply.main().text("SUMMARY");
        let mut times = (reply.start(), reply.end());
        if self.inviter(account)? == Some(Inviter::Core)
            && !uid.is_empty()
            && let Some(mut calendar) = self.own_calendar(account, &uid).await
            && let Some(held) = &calendar.held
        {
            let senders = email.map(|e| e.from).unwrap_or_default();
            let senders: Vec<String> = senders.iter().map(|a| a.email.to_lowercase()).collect();
            let (state, data) = take_in(reply, held, &own, &senders);
            noted = state;
            if title.is_empty() {
                title = held.main().text("SUMMARY");
            }
            if times.0.is_none() {
                times = (held.start(), held.end());
            }
            if let Some(data) = data {
                let put = calendar
                    .provider
                    .put_object(&calendar.id, &uid, &data)
                    .await;
                match put {
                    Ok(()) => drop(self.sync_calendars(account).await),
                    Err(_) => noted = Standing::Unknown,
                }
            }
        }
        let here = TimeZone::system();
        let all_day = times.0.as_ref().is_some_and(|s| s.zone == Zone::Date);
        let text = |m: &Option<Moment>| -> Option<String> {
            let m = m.as_ref()?;
            Some(match all_day {
                true => m.local().date().to_string(),
                false => m.instant(&here)?.to_string(),
            })
        };
        Ok(json!({
            "kind": "answer",
            "guest": { "name": line.param("CN").filter(|n| !n.is_empty()), "email": guest },
            "answer": answer_of(&line),
            "state": noted,
            "title": title,
            "allDay": all_day,
            "start": text(&times.0),
            "end": text(&times.1),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "UID:m1\r\nORGANIZER;CN=Jane:mailto:jane@example.com\r\n";
    const SAM: &str =
        "ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;SCHEDULE-AGENT=CLIENT:mailto:Sam@example.com\r\n";
    const ALEX: &str = "ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:alex@example.com\r\n";

    fn object(events: &[String]) -> Object {
        let events: String = (events.iter())
            .map(|e| format!("BEGIN:VEVENT\r\n{HEAD}{e}END:VEVENT\r\n"))
            .collect();
        let file = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{events}END:VCALENDAR\r\n");
        Object::read(&file).unwrap()
    }

    fn event(start: u32, rest: &str) -> String {
        format!(
            "SEQUENCE:1\r\nDTSTART:20270104T{start:02}0000Z\r\nDTEND:20270104T{:02}0000Z\r\n\
             SUMMARY:Lunch\r\n{rest}",
            start + 1
        )
    }

    fn told(before: Option<&Object>, after: Option<&Object>) -> Vec<(String, String, Object)> {
        let own = ["jane@example.com".to_owned()];
        let now = "2027-01-01T12:00:00Z".parse().unwrap();
        let letters = letters(before, after, &own, now).into_iter();
        letters
            .map(|l| {
                let data = Object::read(&l.data).unwrap();
                (l.to.join(","), data.file.text("METHOD"), data)
            })
            .collect()
    }

    fn brief(letters: &[(String, String, Object)]) -> Vec<(&str, &str)> {
        (letters.iter())
            .map(|(to, method, _)| (to.as_str(), method.as_str()))
            .collect()
    }

    #[test]
    fn guests_hear_once_of_what_concerns_them() {
        let alarm = "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n";
        let lunch = object(&[event(12, &format!("{SAM}{alarm}"))]);
        let new = told(None, Some(&lunch));
        assert_eq!(brief(&new), [("sam@example.com", "REQUEST")]);
        let text = new[0].2.file.write();
        assert!(!text.contains("VALARM") && !text.contains("SCHEDULE-AGENT"));

        // Nothing that a guest sees.
        let reminded = object(&[event(12, SAM)]);
        assert!(told(Some(&lunch), Some(&reminded)).is_empty());
        let both = object(&[event(12, &format!("{SAM}{ALEX}"))]);
        let more = told(Some(&lunch), Some(&both));
        assert_eq!(brief(&more), [("alex@example.com", "REQUEST")]);

        let moved = object(&[event(13, ALEX)]);
        let changed = told(Some(&both), Some(&moved));
        assert_eq!(
            brief(&changed),
            [
                ("sam@example.com", "CANCEL"),
                ("alex@example.com", "REQUEST")
            ]
        );
        let gone = changed[0].2.main();
        assert!(sequence(gone) > 1 && !gone.write().contains("alex@"));

        let cancelled = told(Some(&both), None);
        let all = "sam@example.com,alex@example.com";
        assert_eq!(brief(&cancelled), [(all, "CANCEL")]);
        // The last guest was taken off, and the organizer with them.
        let plain = Object::read(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:m1\r\nDTSTART:20270104T120000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        let alone = told(Some(&lunch), plain.as_ref());
        assert_eq!(brief(&alone), [("sam@example.com", "CANCEL")]);
    }

    #[test]
    fn a_meeting_of_others_is_not_ours_to_announce() {
        let file = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:m2\r\nORGANIZER:mailto:sam@example.com\r\nATTENDEE:mailto:jane@example.com\r\nATTENDEE:mailto:alex@example.com\r\nDTSTART:20270104T120000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let theirs = Object::read(file);
        assert!(told(theirs.as_ref(), None).is_empty());
    }

    #[test]
    fn single_occurrences_travel_alone() {
        let rule = format!("RRULE:FREQ=DAILY;COUNT=5\r\n{SAM}");
        let series = object(&[event(12, &rule)]);
        let one = format!(
            "SEQUENCE:2\r\nRECURRENCE-ID:20270105T120000Z\r\nDTSTART:20270105T150000Z\r\n\
             DTEND:20270105T160000Z\r\nSUMMARY:Lunch\r\n{SAM}"
        );
        let moved = object(&[event(12, &rule), one]);
        let letters = told(Some(&series), Some(&moved));
        assert_eq!(brief(&letters), [("sam@example.com", "REQUEST")]);
        assert!(letters[0].2.whole().is_none());

        let without = object(&[event(12, &format!("EXDATE:20270106T120000Z\r\n{rule}"))]);
        let letters = told(Some(&series), Some(&without));
        assert_eq!(brief(&letters), [("sam@example.com", "CANCEL")]);
        let gone = letters[0].2.main().write();
        assert!(gone.contains("RECURRENCE-ID:20270106T120000Z") && !gone.contains("RRULE"));
        assert!(gone.contains("DTEND:20270106T130000Z"));
    }

    fn reply(who: &str, answer: &str, sequence: u32, stamp: &str) -> Object {
        let file = format!(
            "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:m1\r\nSEQUENCE:{sequence}\r\n\
             DTSTAMP:{stamp}\r\nATTENDEE;PARTSTAT={answer}:mailto:{who}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        Object::read(&file).unwrap()
    }

    #[test]
    fn answers_count_from_the_guest_and_in_their_order() {
        let own = ["jane@example.com".to_owned()];
        let sam = ["sam@example.com".to_owned()];
        let held = object(&[event(12, SAM)]);
        let yes = reply("sam@example.com", "ACCEPTED", 1, "20270102T100000Z");
        let (noted, data) = take_in(&yes, &held, &own, &sam);
        assert_eq!(noted, Standing::Noted);
        let held = Object::read(&data.unwrap()).unwrap();
        assert!(held.file.write().contains("PARTSTAT=ACCEPTED"));
        assert_eq!(take_in(&yes, &held, &own, &sam), (Standing::Noted, None));

        let older = reply("sam@example.com", "DECLINED", 1, "20270102T090000Z");
        assert_eq!(
            take_in(&older, &held, &own, &sam),
            (Standing::Outdated, None)
        );
        let before_the_move = reply("sam@example.com", "DECLINED", 0, "20270102T110000Z");
        let outdated = take_in(&before_the_move, &held, &own, &sam);
        assert_eq!(outdated, (Standing::Outdated, None));

        let later = reply("sam@example.com", "DECLINED", 1, "20270102T110000Z");
        let forged = take_in(&later, &held, &own, &["eve@example.com".to_owned()]);
        assert_eq!(forged, (Standing::Doubtful, None));
        let stranger = reply("eve@example.com", "ACCEPTED", 1, "20270102T110000Z");
        let eve = take_in(&stranger, &held, &own, &["eve@example.com".to_owned()]);
        assert_eq!(eve, (Standing::Doubtful, None));
    }

    #[test]
    fn the_mail_says_it_in_words() {
        let zone = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:m1\r\nORGANIZER:mailto:jane@example.com\r\nATTENDEE:mailto:sam@example.com\r\nDTSTART;TZID=Europe/Berlin:20270104T120000\r\nDTEND;TZID=Europe/Berlin:20270104T133000\r\nSUMMARY:Lunch\\, late\r\nLOCATION:Canteen\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let object = Object::read(zone);
        let own = ["jane@example.com".to_owned()];
        let letter = letters(None, object.as_ref(), &own, Timestamp::UNIX_EPOCH);
        let message = message(&letter[0], "Jane");
        assert_eq!(message.subject, "Invitation: Lunch, late");
        assert_eq!(
            message.text,
            "Jane invites you to \"Lunch, late\".\n\n\
             When: Monday, 4 January 2027, 12:00 to 13:30 (Europe/Berlin)\nWhere: Canteen\n"
        );
    }
}
