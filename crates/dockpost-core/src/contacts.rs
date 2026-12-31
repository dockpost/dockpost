//! The contacts functions add-on views call through the SDK
//! ([ADR 25](../../../docs/decisions/0025-contacts-are-a-contract-of-their-own.md)). Writes go
//! to the provider first and resync, as calendars and tasks do.

use dockpost_model::{Account, AccountId, Contact, Date, Label, Person};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::addons::{ContactsInstance, contacts};
use crate::http::Transport;
use crate::{Core, Error};

pub(crate) const CONTACTS: &str = "contacts.store";

impl<T: Transport> Core<T> {
    pub(crate) async fn contacts_call(&self, method: &str, params: Value) -> Result<Value, Error> {
        let invalid = |e: serde_json::Error| Error::InvalidParams(format!("{method}: {e}"));
        match method {
            "contacts.books" => {
                let mut books = Vec::new();
                for account in self.contact_accounts()? {
                    books.extend(self.cache().address_books(&account.id)?);
                }
                Ok(serde_json::to_value(books).expect("books always serialize"))
            }
            "contacts.contacts" => {
                let mut all = Vec::new();
                for account in self.contact_accounts()? {
                    all.extend(self.cache().contacts(&account.id)?);
                }
                Ok(serde_json::to_value(all).expect("contacts always serialize"))
            }
            "contacts.create" => {
                let params: Create = serde_json::from_value(params).map_err(invalid)?;
                let account = self.contact_account(&params.account)?;
                let person = checked(params.contact)?;
                let mut provider = self.start_contacts(&account).await?;
                let id = provider.create(&params.book, person).await?;
                self.sync_contacts(&account).await?;
                Ok(json!({ "id": id }))
            }
            "contacts.update" => {
                let params: Update = serde_json::from_value(params).map_err(invalid)?;
                let account = self.contact_account(&params.account)?;
                let cached = self.cached_contact(&account.id, &params.id)?;
                let (person, changed) = change(cached.person, params.contact)?;
                if changed != contacts::Fields::default() {
                    let mut provider = self.start_contacts(&account).await?;
                    provider.update(&params.id, person, changed).await?;
                    self.sync_contacts(&account).await?;
                }
                Ok(Value::Null)
            }
            "contacts.remove" => {
                let params: Remove = serde_json::from_value(params).map_err(invalid)?;
                let account = self.contact_account(&params.account)?;
                self.cached_contact(&account.id, &params.id)?;
                let mut provider = self.start_contacts(&account).await?;
                provider.remove(&params.id).await?;
                self.sync_contacts(&account).await?;
                Ok(Value::Null)
            }
            _ => Err(Error::UnknownMethod(method.to_owned())),
        }
    }

    async fn start_contacts(&self, account: &Account) -> Result<ContactsInstance<T>, Error> {
        self.provider(&account.provider)?
            .start_contacts(self.http.clone(), account)
            .await
    }

    fn cached_contact(&self, account: &AccountId, id: &str) -> Result<Contact, Error> {
        self.cache()
            .contact(account, id)?
            .ok_or_else(|| Error::InvalidParams(format!("no contact {id}")))
    }

    fn has_contacts(&self, account: &Account) -> bool {
        let provider = self.provider(&account.provider);
        account.uses(CONTACTS) && provider.is_ok_and(|p| p.serves_contacts())
    }

    pub(crate) fn contact_accounts(&self) -> Result<Vec<Account>, Error> {
        let mut accounts = self.accounts()?;
        accounts.retain(|a| self.has_contacts(a));
        Ok(accounts)
    }

    fn contact_account(&self, id: &str) -> Result<Account, Error> {
        let account = self.account(&AccountId(id.to_owned()))?;
        if !self.has_contacts(&account) {
            return Err(Error::InvalidParams(format!("{id} has no contacts in use")));
        }
        Ok(account)
    }
}

/// Lays `changes` over a contact: the person it becomes, and which fields differ now.
fn change(old: Person, changes: Map<String, Value>) -> Result<(Person, contacts::Fields), Error> {
    let invalid = |e: serde_json::Error| Error::InvalidParams(format!("contact: {e}"));
    let named = |key: &str| changes.contains_key(key);
    let (full, parts) = (named("name"), named("given") || named("surname"));
    let mut person = serde_json::to_value(&old).expect("a person always serializes");
    for (key, value) in changes {
        person[key] = value;
    }
    let mut person: Person = serde_json::from_value(person).map_err(invalid)?;
    // Half a change of the name would leave two names on the server.
    if full && !parts {
        (person.given, person.surname) = (String::new(), String::new());
    } else if parts && !full {
        person.name = String::new();
    }
    let person = checked(person)?;
    let name = |p: &Person| (p.name.clone(), p.given.clone(), p.surname.clone());
    use contacts::Fields;
    let changed = [
        (Fields::NAME, name(&person) != name(&old)),
        (Fields::COMPANY, person.company != old.company),
        (Fields::JOB_TITLE, person.job_title != old.job_title),
        (Fields::EMAILS, person.emails != old.emails),
        (Fields::PHONES, person.phones != old.phones),
        (Fields::ADDRESSES, person.addresses != old.addresses),
        (Fields::BIRTHDAY, person.birthday != old.birthday),
        (Fields::NOTES, person.notes != old.notes),
    ]
    .into_iter()
    .filter(|(_, differs)| *differs)
    .fold(Fields::default(), |all, (field, _)| all | field);
    Ok((person, changed))
}

/// The person as it can be saved: without empty entries, and with a full name.
fn checked(mut person: Person) -> Result<Person, Error> {
    let invalid = |what: &str| Err(Error::InvalidParams(format!("contact: {what}")));
    person.emails.retain(|e| !e.value.trim().is_empty());
    person.phones.retain(|e| !e.value.trim().is_empty());
    person.addresses.retain(|a| {
        [&a.street, &a.postcode, &a.town, &a.region, &a.country]
            .iter()
            .any(|part| !part.trim().is_empty())
    });
    let mut labels =
        (person.emails.iter().map(|e| e.label)).chain(person.addresses.iter().map(|a| a.label));
    if labels.any(|label| label == Label::Mobile) {
        return invalid("only a phone number can be mobile");
    }
    if !person.birthday.is_empty() && !is_birthday(&person.birthday) {
        return invalid("a birthday such as 1980-02-29, or --02-29 without the year");
    }
    if person.name.trim().is_empty() {
        let parts = format!("{} {}", person.given.trim(), person.surname.trim());
        let email = person.emails.first().map_or("", |e| &e.value);
        let name = [parts.trim(), person.company.trim(), email]
            .into_iter()
            .find(|name| !name.is_empty());
        let Some(name) = name.map(str::to_owned) else {
            return invalid("a name, a company or an email address");
        };
        person.name = name;
    }
    Ok(person)
}

/// Whether it is a day such as `1980-02-29`, or `--02-29` without the year.
pub(crate) fn is_birthday(text: &str) -> bool {
    let day = match text.strip_prefix("--") {
        // A leap year, or 29 February would be no day.
        Some(rest) => format!("2000-{rest}"),
        None => text.to_owned(),
    };
    day.len() == 10 && day.parse::<Date>().is_ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    account: String,
    book: String,
    contact: Person,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    account: String,
    id: String,
    /// Only what changes.
    contact: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove {
    account: String,
    id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(old: &Person, changes: Value) -> Result<(Person, contacts::Fields), Error> {
        let Value::Object(changes) = changes else {
            unreachable!("tests pass objects")
        };
        change(old.clone(), changes)
    }

    #[test]
    fn a_change_names_only_what_differs_and_keeps_one_name() {
        let jane = Person {
            name: "Jane Doe".to_owned(),
            given: "Jane".to_owned(),
            surname: "Doe".to_owned(),
            company: "Example".to_owned(),
            ..Person::default()
        };

        let (person, fields) =
            changed(&jane, json!({ "surname": "Roe", "company": "Example" })).unwrap();
        assert_eq!(person.name, "Jane Roe");
        assert_eq!(fields, contacts::Fields::NAME);

        let (person, _) = changed(&jane, json!({ "name": "J. Doe" })).unwrap();
        assert_eq!((person.given.as_str(), person.surname.as_str()), ("", ""));

        assert!(changed(&jane, json!({ "photo": "x" })).is_err());
        assert!(
            changed(
                &jane,
                json!({ "emails": [{ "label": "mobile", "value": "a@b.c" }] })
            )
            .is_err()
        );
    }

    #[test]
    fn a_contact_needs_something_to_be_called_by() {
        assert!(checked(Person::default()).is_err());
        let company = Person {
            company: "Example".to_owned(),
            ..Person::default()
        };
        assert_eq!(checked(company).unwrap().name, "Example");
    }

    #[test]
    fn birthdays_are_days_with_or_without_a_year() {
        for good in ["1980-02-29", "--02-29", "--12-31"] {
            assert!(is_birthday(good), "{good}");
        }
        for bad in ["1981-02-29", "--02-30", "02-29", "1980", "19800229"] {
            assert!(!is_birthday(bad), "{bad}");
        }
    }
}
