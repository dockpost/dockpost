//! The provider-neutral model of mail, calendars, tasks and contacts.
//!
//! Every provider (JMAP, Microsoft Graph, …) maps its objects to these types, so
//! modules such as the mail view never see provider differences. Each object
//! keeps the provider's own ID as `remote_id`, unique within its account.
//! Sync state lives per account and collection, not per object, because both
//! JMAP (`state`) and Graph (delta links) track it that way.

pub use jiff::Timestamp;
pub use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// The core's own ID for an account, stable across sign-ins.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct AccountId(pub String);

/// A sign-in, served by a provider add-on; what it offers is up to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    /// The add-on ID of the provider that serves it, such as `dockpost.jmap`.
    pub provider: String,
    pub remote_id: String,
    pub name: String,
    /// Where the provider is reached: the JMAP session URL, or the Graph API base.
    pub server: String,
    /// The contracts it offers, such as `mail.store`, and whether the user uses each.
    pub contracts: Vec<Contract>,
}

impl Account {
    pub fn uses(&self, contract: &str) -> bool {
        self.contracts
            .iter()
            .any(|c| c.enabled && c.name == contract)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub name: String,
    pub enabled: bool,
}

/// What a mailbox is for, independent of its name or language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Inbox,
    Archive,
    Drafts,
    Sent,
    Junk,
    Trash,
}

/// A folder or a label. An email can be in several mailboxes on providers with labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub account: AccountId,
    pub remote_id: String,
    pub name: String,
    pub parent: Option<String>,
    pub role: Option<Role>,
    pub sort_order: u32,
    pub total: u64,
    pub unread: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub account: AccountId,
    pub remote_id: String,
    /// Oldest first.
    pub emails: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

/// An email as message lists show it; bodies and attachments are fetched on demand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Email {
    pub account: AccountId,
    pub remote_id: String,
    pub thread: String,
    pub mailboxes: Vec<String>,
    pub flags: Flags,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub subject: String,
    pub received_at: Timestamp,
    pub preview: String,
    pub size: u64,
    pub has_attachment: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// The provider's ID for downloading the content.
    pub remote_id: String,
    pub name: Option<String>,
    pub media_type: String,
    pub size: u64,
    /// Referenced from the HTML body (`cid:`) rather than listed as a file.
    pub inline: bool,
}

/// A calendar of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    pub account: AccountId,
    pub remote_id: String,
    pub name: String,
    /// A CSS colour such as `#3555e0`, if the server has one.
    pub color: Option<String>,
    pub is_default: bool,
    pub read_only: bool,
}

/// When an event takes place; `end` is not included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventTime {
    AllDay { start: Date, end: Date },
    Timed { start: Timestamp, end: Timestamp },
}

pub use jiff::civil::Date;

/// One occurrence, as providers expand them within the sync window (ADR 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub account: AccountId,
    pub remote_id: String,
    pub calendar: String,
    /// The series this occurrence belongs to.
    pub series: Option<String>,
    pub title: String,
    pub location: String,
    pub description: String,
    pub time: EventTime,
    /// The IANA time zone it was planned in, such as `Europe/Berlin`.
    pub time_zone: Option<String>,
    pub busy: bool,
}

/// A task list of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskList {
    pub account: AccountId,
    pub remote_id: String,
    pub name: String,
    pub is_default: bool,
}

/// A task. `important` stands for a high JSCalendar priority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub account: AccountId,
    pub remote_id: String,
    pub list: String,
    pub title: String,
    pub notes: String,
    pub due: Option<Date>,
    pub done: bool,
    pub important: bool,
}

/// An address book of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBook {
    pub account: AccountId,
    #[serde(rename = "id")]
    pub remote_id: String,
    pub name: String,
    pub is_default: bool,
    pub read_only: bool,
}

/// A contact, as views get it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Contact {
    pub account: AccountId,
    #[serde(rename = "id")]
    pub remote_id: String,
    pub book: String,
    #[serde(flatten)]
    pub person: Person,
    /// The server keeps more about them than `person` can say.
    pub more: bool,
}

/// What a contact says; what it does not say is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Person {
    pub name: String,
    pub given: String,
    pub surname: String,
    pub company: String,
    pub job_title: String,
    pub emails: Vec<Entry>,
    pub phones: Vec<Entry>,
    pub addresses: Vec<Postal>,
    /// ISO 8601: `1980-02-29`, or `--02-29` without the year.
    pub birthday: String,
    pub notes: String,
}

/// What an address or number is for. `Mobile` is for phone numbers only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Label {
    Home,
    Work,
    Mobile,
    #[default]
    Other,
}

/// An email address or a phone number.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The provider's own name for it within the contact; empty for a new one.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: Label,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Postal {
    /// As in `Entry`.
    pub id: String,
    pub label: Label,
    pub street: String,
    pub postcode: String,
    pub town: String,
    pub region: String,
    pub country: String,
}
