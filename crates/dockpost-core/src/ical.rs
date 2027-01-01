//! iCalendar (RFC 5545), as far as invitations need it: read into blocks, changed there and written
//! back with everything Dockpost does not know.

use dockpost_model::{TimeZone, Timestamp};
use jiff::civil::DateTime;
use occur::sets::{RecurrenceSet, Stamp};

/// Deeper than any calendar goes; what a server sends must not exhaust the stack.
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// An unfolded line.
    Line(String),
    Block(Block),
}

/// What stands between a `BEGIN` and its `END`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Block {
    /// In capitals.
    pub(crate) name: String,
    pub(crate) items: Vec<Item>,
}

/// A content line, taken apart.
#[derive(Debug, PartialEq)]
pub(crate) struct Property<'a> {
    /// In capitals.
    pub(crate) name: String,
    params: Vec<(String, String)>,
    /// Still escaped.
    pub(crate) value: &'a str,
}

impl<'a> Property<'a> {
    pub(crate) fn parse(line: &'a str) -> Self {
        let mut quoted = false;
        let mut outside = |c: char| {
            quoted ^= c == '"';
            !quoted
        };
        let mut cuts = Vec::new();
        let mut colon = line.len();
        for (i, c) in line.char_indices() {
            if outside(c) && c == ':' {
                colon = i;
                break;
            }
            if c == ';' && !quoted_before(line, i) {
                cuts.push(i);
            }
        }
        let mut parts = Vec::new();
        let mut start = 0;
        for cut in cuts.into_iter().chain([colon]) {
            parts.push(&line[start..cut]);
            start = cut + 1;
        }
        let name = parts.remove(0);
        let params = parts.into_iter().map(|p| match p.split_once('=') {
            Some((name, value)) => (name.trim().to_ascii_uppercase(), value.to_owned()),
            None => (p.trim().to_ascii_uppercase(), String::new()),
        });
        Self {
            name: name.trim().to_ascii_uppercase(),
            params: params.collect(),
            value: line.get(colon + 1..).unwrap_or_default(),
        }
    }

    /// The first value of a parameter, without quotes.
    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        let found = self.params.iter().find(|(n, _)| n == name)?;
        Some(found.1.trim_matches('"'))
    }

    /// The line with one parameter set, or without it.
    pub(crate) fn with(&self, param: &str, value: Option<&str>) -> String {
        let kept = self.params.iter().filter(|(n, _)| n != param);
        let params = kept.map(|(n, v)| format!(";{n}={v}"));
        let set = value.map(|v| format!(";{param}={v}"));
        let params: String = params.chain(set).collect();
        format!("{}{params}:{}", self.name, self.value)
    }

    pub(crate) fn text(&self) -> String {
        unescape(self.value)
    }
}

fn quoted_before(line: &str, at: usize) -> bool {
    line[..at].bytes().filter(|b| *b == b'"').count() % 2 == 1
}

impl Block {
    pub(crate) fn new(name: &str, lines: Vec<String>) -> Self {
        Self {
            name: name.to_owned(),
            items: lines.into_iter().map(Item::Line).collect(),
        }
    }

    /// The first block of a text, such as a whole `VCALENDAR`.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut open: Vec<Self> = Vec::new();
        for line in unfold(text) {
            let property = Property::parse(&line);
            match property.name.as_str() {
                "BEGIN" if open.len() == MAX_DEPTH => return None,
                "BEGIN" => {
                    let name = property.value.trim().to_ascii_uppercase();
                    open.push(Self::new(&name, Vec::new()));
                }
                "END" => {
                    let done = open.pop()?;
                    match open.last_mut() {
                        Some(outer) => outer.items.push(Item::Block(done)),
                        None => return Some(done),
                    }
                }
                _ => {
                    if let Some(block) = open.last_mut() {
                        block.items.push(Item::Line(line));
                    }
                }
            }
        }
        None
    }

    pub(crate) fn write(&self) -> String {
        let mut text = String::new();
        self.write_to(&mut text);
        text
    }

    fn write_to(&self, text: &mut String) {
        fold(&format!("BEGIN:{}", self.name), text);
        for item in &self.items {
            match item {
                Item::Line(line) => fold(line, text),
                Item::Block(block) => block.write_to(text),
            }
        }
        fold(&format!("END:{}", self.name), text);
    }

    pub(crate) fn properties(&self) -> impl Iterator<Item = Property<'_>> {
        self.items.iter().filter_map(|item| match item {
            Item::Line(line) => Some(Property::parse(line)),
            Item::Block(_) => None,
        })
    }

    pub(crate) fn get(&self, name: &str) -> Option<Property<'_>> {
        self.properties().find(|p| p.name == name)
    }

    /// The text of a property, empty if it is missing.
    pub(crate) fn text(&self, name: &str) -> String {
        self.get(name).map(|p| p.text()).unwrap_or_default()
    }

    pub(crate) fn blocks<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.items.iter().filter_map(move |item| match item {
            Item::Block(block) if block.name == name => Some(block),
            _ => None,
        })
    }

    pub(crate) fn blocks_mut<'a>(
        &'a mut self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a mut Self> {
        self.items.iter_mut().filter_map(move |item| match item {
            Item::Block(block) if block.name == name => Some(block),
            _ => None,
        })
    }

    pub(crate) fn remove(&mut self, names: &[&str]) {
        self.items.retain(|item| match item {
            Item::Line(line) => !names.contains(&Property::parse(line).name.as_str()),
            Item::Block(_) => true,
        });
    }

    /// Adds lines before the blocks inside, where they belong.
    pub(crate) fn add(&mut self, lines: impl IntoIterator<Item = String>) {
        let is_block = |item: &Item| matches!(item, Item::Block(_));
        let at = self.items.iter().position(is_block);
        let at = at.unwrap_or(self.items.len());
        self.items.splice(at..at, lines.into_iter().map(Item::Line));
    }
}

/// The lines of a text, with those that go on joined.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        // Not even a lone line end may come out again as one.
        let line: String = line
            .chars()
            .filter(|c| *c == '\t' || !c.is_control())
            .collect();
        match (line.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(more), Some(last)) => last.push_str(more),
            _ if line.is_empty() => {}
            _ => lines.push(line),
        }
    }
    lines
}

/// Writes a line in pieces of 75 octets at most.
fn fold(line: &str, text: &mut String) {
    let mut width = 0;
    for c in line.chars() {
        if width + c.len_utf8() > 75 {
            text.push_str("\r\n ");
            width = 1;
        }
        text.push(c);
        width += c.len_utf8();
    }
    text.push_str("\r\n");
}

pub(crate) fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            },
            (c, _) => out.push(c),
        }
    }
    out
}

const DAY: i64 = 86_400;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Zone {
    /// A whole day.
    Date,
    /// The same time on the clock everywhere.
    Floating,
    Utc,
    /// With the name the file uses.
    In(TimeZone, String),
}

/// A point in time as an event names it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Moment {
    /// Seconds since 1970: of the instant with a zone, of the clock's time without.
    pub(crate) key: i64,
    pub(crate) zone: Zone,
}

fn on_clock(key: i64) -> DateTime {
    let at = Timestamp::from_second(key).unwrap_or(Timestamp::UNIX_EPOCH);
    at.to_zoned_datetime(TimeZone::UTC).datetime()
}

fn in_zone(local: DateTime, zone: TimeZone) -> Option<i64> {
    Some(local.to_zoned_datetime(zone).ok()?.timestamp().as_second())
}

impl Moment {
    /// The value of a property such as `DTSTART`; `zones` are the file's own.
    pub(crate) fn read(property: &Property, zones: &str) -> Option<Self> {
        let value = property.value.trim();
        let line = match property.param("TZID") {
            _ if value.len() == 8 => format!("DTSTART;VALUE=DATE:{value}"),
            Some(zone) if !value.ends_with('Z') => format!("DTSTART;TZID=\"{zone}\":{value}"),
            _ => format!("DTSTART:{value}"),
        };
        let set = RecurrenceSet::parse(&format!("{zones}{line}"));
        // A zone that nobody knows: better the time on the clock than no event.
        let set = set.or_else(|_| RecurrenceSet::parse(&format!("DTSTART:{value}")));
        let (key, zone) = match set.ok()?.dtstart() {
            Stamp::Date(date) => (date.days() * DAY, Zone::Date),
            Stamp::Floating(at) => (at.civil_seconds(), Zone::Floating),
            Stamp::Utc(at) => (at.civil_seconds(), Zone::Utc),
            Stamp::Zoned(at, tz) => {
                let name = property.param("TZID").unwrap_or_default().to_owned();
                let key = in_zone(on_clock(at.civil_seconds()), tz.clone())?;
                (key, Zone::In(tz.clone(), name))
            }
            _ => return None,
        };
        Some(Self { key, zone })
    }

    /// Every value of properties such as `EXDATE`.
    pub(crate) fn read_all(block: &Block, name: &str, zones: &str) -> Vec<Self> {
        let mut out = Vec::new();
        for property in block.properties().filter(|p| p.name == name) {
            for value in property.value.split(',') {
                let zone = property.param("TZID");
                let zone = zone.map(|z| format!(";TZID=\"{z}\"")).unwrap_or_default();
                let line = format!("{name}{zone}:{value}");
                out.extend(Self::read(&Property::parse(&line), zones));
            }
        }
        out
    }

    /// The time on its clock.
    pub(crate) fn local(&self) -> DateTime {
        match &self.zone {
            Zone::In(tz, _) => match Timestamp::from_second(self.key) {
                Ok(at) => at.to_zoned_datetime(tz.clone()).datetime(),
                Err(_) => on_clock(self.key),
            },
            _ => on_clock(self.key),
        }
    }

    /// The instant it means to someone in the zone `here`.
    pub(crate) fn instant(&self, here: &TimeZone) -> Option<Timestamp> {
        let key = match self.zone {
            Zone::Utc | Zone::In(..) => self.key,
            Zone::Date | Zone::Floating => in_zone(self.local(), here.clone())?,
        };
        Timestamp::from_second(key).ok()
    }

    /// Whether both mean the same occurrence, however each file writes it.
    pub(crate) fn same(&self, other: &Self) -> bool {
        let fixed = |m: &Self| matches!(m.zone, Zone::Utc | Zone::In(..));
        if self.zone == Zone::Date || other.zone == Zone::Date {
            self.local().date() == other.local().date()
        } else if fixed(self) && fixed(other) {
            self.key == other.key
        } else {
            self.local() == other.local()
        }
    }

    /// The same time in the zone of `other`, if both are instants.
    pub(crate) fn written_as(&self, other: &Self) -> Self {
        let fixed = |m: &Self| matches!(m.zone, Zone::Utc | Zone::In(..));
        let zone = if fixed(self) && fixed(other) {
            other.zone.clone()
        } else {
            self.zone.clone()
        };
        Self {
            key: self.key,
            zone,
        }
    }

    /// The property that says it, such as `EXDATE;TZID=Europe/Berlin:20261224T170000`.
    pub(crate) fn write(&self, name: &str) -> String {
        let local = self.local();
        let time = local.strftime("%Y%m%dT%H%M%S");
        match &self.zone {
            Zone::Date => format!("{name};VALUE=DATE:{}", local.strftime("%Y%m%d")),
            Zone::Floating => format!("{name}:{time}"),
            Zone::Utc => format!("{name}:{time}Z"),
            Zone::In(_, zone) => format!("{name};TZID=\"{zone}\":{time}"),
        }
    }
}

/// Seconds in a duration such as `P1DT15M`.
// ponytail: a day is 24 hours, also when the clocks change.
pub(crate) fn duration(text: &str) -> Option<i64> {
    let span: jiff::Span = text.trim().parse().ok()?;
    let days = i64::from(span.get_weeks()) * 7 + i64::from(span.get_days());
    let hours = days * 24 + i64::from(span.get_hours());
    Some((hours * 60 + span.get_minutes()) * 60 + span.get_seconds())
}
