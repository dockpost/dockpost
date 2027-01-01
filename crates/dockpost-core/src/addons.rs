//! The add-on host: runs add-on logic as WebAssembly components
//! ([ADR 3](../../../docs/decisions/0003-wasmtime-component-model-for-add-on-logic.md))
//! and grants each one only what its manifest declares.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use dockpost_addon::Manifest;
use dockpost_cache::AddonDatabase;
use dockpost_model::{
    Account, AccountId, Address, AddressBook, Calendar, Contact, Date, Email, Entry, Event,
    EventTime, Flags, Label, Mailbox, Person, Postal, Role, Task, TaskList, Timestamp,
};
use url::{Origin, Url};
use wasmtime::component::{Component, HasSelf, InstancePre, Linker, Resource, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::connections::{Connection, base64_lines, connect};
use crate::contacts::is_birthday;
use crate::http::{Body, HttpError, HttpRequest, Method, SLOWEST_UPLOAD, Transport};
use crate::{Credentials, Error, credentials, ensure_secure};

/// Every mail interface a provider may export; the optional ones are loaded only if it does.
mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package dockpost:host;
            world mail {
                include dockpost:provider/mail-html-provider@1.15.0;
                export dockpost:provider/mail-attachments@1.15.0;
                export dockpost:provider/mail-files@1.15.0;
                export dockpost:provider/mail-recipients@1.15.0;
                export dockpost:provider/mail-headers@1.15.0;
                export dockpost:provider/mail-headers-many@1.15.0;
                export dockpost:provider/mail-bodies@1.15.0;
                export dockpost:provider/mail-search@1.15.0;
                export dockpost:provider/mail-embedded@1.15.0;
                export dockpost:provider/mail-folders@1.15.0;
                export dockpost:provider/mail-rules@1.15.0;
                export dockpost:provider/mail-attachment-data@1.15.0;
                export dockpost:provider/mail-watch@1.15.0;
                export dockpost:provider/mail-find@1.15.0;
                export dockpost:provider/mail-source@1.15.0;
                export dockpost:provider/mail-invitations@1.15.0;
                export dockpost:provider/mail-answers@1.15.0;
                export dockpost:provider/mail-meetings@1.15.0;
            }
        ",
        path: "../../wit",
        world: "dockpost:host/mail",
        imports: { default: async },
        exports: { default: async },
        with: {
            "dockpost:provider/connections.connection": crate::connections::Connection,
        },
    });
}

/// Every provider signs in through this world; mail providers add `store` on top.
mod account_bindings {
    wasmtime::component::bindgen!({
        world: "account-provider",
        path: "../../wit",
        imports: { default: async },
        exports: { default: async },
        with: {
            "dockpost:provider/http": super::bindings::dockpost::provider::http,
            "dockpost:provider/connections": super::bindings::dockpost::provider::connections,
            "dockpost:provider/database": super::bindings::dockpost::provider::database,
            "dockpost:provider/servers": super::bindings::dockpost::provider::servers,
        },
    });
}

/// Calendar providers, built on the same imports.
mod calendar_bindings {
    wasmtime::component::bindgen!({
        inline: "
            package dockpost:calendars;
            world calendars {
                include dockpost:provider/calendar-guests-provider@1.15.0;
                export dockpost:provider/calendar-files@1.15.0;
            }
        ",
        world: "dockpost:calendars/calendars",
        path: "../../wit",
        imports: { default: async },
        exports: { default: async },
        with: {
            "dockpost:provider/http": super::bindings::dockpost::provider::http,
            "dockpost:provider/connections": super::bindings::dockpost::provider::connections,
            "dockpost:provider/database": super::bindings::dockpost::provider::database,
            "dockpost:provider/servers": super::bindings::dockpost::provider::servers,
            "dockpost:provider/types": super::bindings::dockpost::provider::types,
        },
    });
}

/// Task providers, built on the same imports.
mod tasks_bindings {
    wasmtime::component::bindgen!({
        world: "tasks-provider",
        path: "../../wit",
        imports: { default: async },
        exports: { default: async },
        with: {
            "dockpost:provider/http": super::bindings::dockpost::provider::http,
            "dockpost:provider/connections": super::bindings::dockpost::provider::connections,
            "dockpost:provider/database": super::bindings::dockpost::provider::database,
            "dockpost:provider/servers": super::bindings::dockpost::provider::servers,
            "dockpost:provider/types": super::bindings::dockpost::provider::types,
        },
    });
}

/// Contacts providers, built on the same imports.
mod contacts_bindings {
    wasmtime::component::bindgen!({
        world: "contacts-provider",
        path: "../../wit",
        imports: { default: async },
        exports: { default: async },
        with: {
            "dockpost:provider/http": super::bindings::dockpost::provider::http,
            "dockpost:provider/connections": super::bindings::dockpost::provider::connections,
            "dockpost:provider/database": super::bindings::dockpost::provider::database,
            "dockpost:provider/servers": super::bindings::dockpost::provider::servers,
            "dockpost:provider/types": super::bindings::dockpost::provider::types,
        },
    });
}

pub(crate) use account_bindings::exports::dockpost::provider::account;
pub(crate) use bindings::dockpost::provider::connections;
use bindings::dockpost::provider::{database, http, servers};
use bindings::exports::dockpost::provider::mail_answers as answers;
use bindings::exports::dockpost::provider::mail_attachment_data as data;
use bindings::exports::dockpost::provider::mail_attachments as files;
use bindings::exports::dockpost::provider::mail_bodies as bodies;
use bindings::exports::dockpost::provider::mail_embedded as embedded;
use bindings::exports::dockpost::provider::mail_files as sending;
pub(crate) use bindings::exports::dockpost::provider::mail_find as find;
use bindings::exports::dockpost::provider::mail_folders as folders;
use bindings::exports::dockpost::provider::mail_headers as headers;
use bindings::exports::dockpost::provider::mail_headers_many as many_headers;
use bindings::exports::dockpost::provider::mail_html as html;
pub(crate) use bindings::exports::dockpost::provider::mail_invitations as invitations;
use bindings::exports::dockpost::provider::mail_meetings as meetings;
use bindings::exports::dockpost::provider::mail_recipients as recipients;
use bindings::exports::dockpost::provider::mail_rules as rules;
use bindings::exports::dockpost::provider::mail_search as search;
pub(crate) use bindings::exports::dockpost::provider::mail_source as source;
pub(crate) use bindings::exports::dockpost::provider::mail_store as store;
use bindings::exports::dockpost::provider::mail_watch as watch;
use calendar_bindings::exports::dockpost::provider::calendar_files as objects;
pub(crate) use calendar_bindings::exports::dockpost::provider::calendar_guests as guests;
use calendar_bindings::exports::dockpost::provider::calendar_reminders as reminders;
pub(crate) use calendar_bindings::exports::dockpost::provider::calendar_store as calendar;
pub(crate) use contacts_bindings::exports::dockpost::provider::contacts_store as contacts;
pub(crate) use tasks_bindings::exports::dockpost::provider::tasks_store as tasks;

// Dockpost's own providers for development builds and tests, as `npm run build` fetched them
// (see build.rs).
#[cfg(debug_assertions)]
const JMAP_MANIFEST: &str = include_str!(env!("DOCKPOST_JMAP_MANIFEST"));
#[cfg(debug_assertions)]
const JMAP_COMPONENT: &[u8] = include_bytes!(env!("DOCKPOST_JMAP_PROVIDER"));
#[cfg(debug_assertions)]
const GRAPH_MANIFEST: &str = include_str!(env!("DOCKPOST_GRAPH_MANIFEST"));
#[cfg(debug_assertions)]
const GRAPH_COMPONENT: &[u8] = include_bytes!(env!("DOCKPOST_GRAPH_PROVIDER"));

/// The largest response body handed to a component.
const MAX_RESPONSE: usize = 64 << 20;
/// The most uploads one message takes, and the largest body of one.
const MAX_UPLOADS: usize = 1000;
const MAX_UPLOAD: u64 = 100 << 20;
/// How long a provider may wait for news; the contract tells it to stop before.
const MAX_WAIT: Duration = Duration::from_secs(29 * 60);

pub(crate) fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.consume_fuel(true);
        Engine::new(&config).expect("a valid engine configuration")
    })
}

/// What one call into a component may consume.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Roughly WebAssembly instructions; time spent waiting on the network is free.
    pub(crate) fuel: u64,
    pub(crate) memory: usize,
    /// Wall-clock time, network included.
    pub(crate) time: Duration,
}

impl Limits {
    pub(crate) const PROVIDER: Self = Self {
        // A first sync of 500 emails takes about 25 million.
        fuel: 5_000_000_000,
        memory: 256 << 20,
        time: Duration::from_secs(300),
    };
}

/// The most table elements (function references and resources) one instance may hold.
const MAX_TABLE_ELEMENTS: usize = 100_000;

/// Stops an instance that grows its memory past `Limits::memory`.
struct MemoryLimit(usize);

impl ResourceLimiter for MemoryLimit {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.0 {
            return Err(wasmtime::Error::new(MemoryExceeded(self.0)));
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= MAX_TABLE_ELEMENTS)
    }
}

#[derive(Debug)]
struct MemoryExceeded(usize);

impl std::fmt::Display for MemoryExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the add-on needed more than {} MiB of memory",
            self.0 >> 20
        )
    }
}

impl std::error::Error for MemoryExceeded {}

/// Describes why a component stopped, without its wasm backtrace.
fn trapped(error: wasmtime::Error) -> Error {
    if let Some(exceeded) = error.downcast_ref::<MemoryExceeded>() {
        return Error::Addon(exceeded.to_string());
    }
    let reason = match error.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::OutOfFuel) => "the add-on used up its computing budget".to_owned(),
        Some(trap) => format!("the add-on stopped: {trap}"),
        None => format!("the add-on stopped: {}", error.root_cause()),
    };
    Error::Addon(reason)
}

async fn within<R>(
    limits: Limits,
    call: impl Future<Output = wasmtime::Result<R>>,
) -> Result<R, Error> {
    tokio::time::timeout(limits.time, call)
        .await
        .map_err(|_| {
            Error::Addon(format!(
                "the add-on took longer than {} seconds",
                limits.time.as_secs()
            ))
        })?
        .map_err(trapped)
}

fn addon(error: impl std::fmt::Display) -> Error {
    Error::Addon(error.to_string())
}

/// A mail provider's component, ready to instantiate: `mail-store`, and `mail-html` if it
/// exports it.
struct MailPre<T: Transport> {
    pre: InstancePre<HostState<T>>,
    store: store::GuestIndices,
    html: Option<html::GuestIndices>,
    files: Option<files::GuestIndices>,
    sending: Option<sending::GuestIndices>,
    recipients: Option<recipients::GuestIndices>,
    headers: Option<headers::GuestIndices>,
    many_headers: Option<many_headers::GuestIndices>,
    bodies: Option<bodies::GuestIndices>,
    search: Option<search::GuestIndices>,
    embedded: Option<embedded::GuestIndices>,
    folders: Option<folders::GuestIndices>,
    rules: Option<rules::GuestIndices>,
    data: Option<data::GuestIndices>,
    watch: Option<watch::GuestIndices>,
    find: Option<find::GuestIndices>,
    source: Option<source::GuestIndices>,
    invitations: Option<invitations::GuestIndices>,
    answers: Option<answers::GuestIndices>,
    meetings: Option<meetings::GuestIndices>,
}

/// A calendar provider's component, ready to instantiate.
struct CalendarPre<T: Transport> {
    pre: InstancePre<HostState<T>>,
    store: calendar::GuestIndices,
    /// Since provider 1.10; older components know no reminders.
    reminders: Option<reminders::GuestIndices>,
    /// Since provider 1.14.
    objects: Option<objects::GuestIndices>,
    /// Since provider 1.15.
    guests: Option<guests::GuestIndices>,
}

/// A loaded provider add-on, ready to sign accounts in and serve them.
pub(crate) struct Provider<T: Transport> {
    /// The add-on ID accounts it serves are stored under.
    pub(crate) id: String,
    pub(crate) account: Option<dockpost_addon::AccountEntry>,
    signs_in: account_bindings::AccountProviderPre<HostState<T>>,
    /// Only for providers of `mail.store`.
    mail: Option<MailPre<T>>,
    /// Only for providers of `calendar.store`.
    calendar: Option<CalendarPre<T>>,
    /// Only for providers of `tasks.store`.
    tasks: Option<tasks_bindings::TasksProviderPre<HostState<T>>>,
    /// Only for providers of `contacts.store`.
    contacts: Option<contacts_bindings::ContactsProviderPre<HostState<T>>>,
    data: Arc<Mutex<AddonData>>,
    hosts: Vec<String>,
    limits: Limits,
    pub(crate) version: String,
    /// The contracts it can serve.
    pub(crate) provides: Vec<String>,
}

impl<T: Transport> Provider<T> {
    #[cfg(debug_assertions)]
    pub(crate) fn jmap() -> Result<Self, Error> {
        static COMPONENT: OnceLock<Result<Component, String>> = OnceLock::new();
        Self::dev(&COMPONENT, JMAP_MANIFEST, JMAP_COMPONENT)
    }

    #[cfg(debug_assertions)]
    pub(crate) fn graph() -> Result<Self, Error> {
        static COMPONENT: OnceLock<Result<Component, String>> = OnceLock::new();
        Self::dev(&COMPONENT, GRAPH_MANIFEST, GRAPH_COMPONENT)
    }

    /// Compiles one of the providers built with this crate once per process.
    #[cfg(debug_assertions)]
    fn dev(
        compiled: &OnceLock<Result<Component, String>>,
        manifest: &str,
        bytes: &[u8],
    ) -> Result<Self, Error> {
        let component = compiled
            .get_or_init(|| Component::new(engine(), bytes).map_err(|e| e.to_string()))
            .as_ref()
            .map_err(addon)?;
        Self::load(manifest, component, Limits::PROVIDER)
    }

    /// Compiles an installed package's component.
    pub(crate) fn from_package(package: &dockpost_addon::Package) -> Result<Self, Error> {
        let bytes = package.component().ok_or_else(|| {
            Error::Addon(format!(
                "{} provides no store",
                package.manifest.id.as_str()
            ))
        })?;
        let component = Component::new(engine(), bytes).map_err(addon)?;
        Self::link(package.manifest.clone(), &component, Limits::PROVIDER)
    }

    /// Checks the manifest and links the component against only the host interfaces a
    /// provider gets: `http`, and the WASI basics without files, sockets or environment.
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn load(
        manifest: &str,
        component: &Component,
        limits: Limits,
    ) -> Result<Self, Error> {
        Self::link(Manifest::parse(manifest).map_err(addon)?, component, limits)
    }

    fn link(manifest: Manifest, component: &Component, limits: Limits) -> Result<Self, Error> {
        let mut linker = Linker::new(engine());
        add_wasi_basics(&mut linker).map_err(addon)?;
        http::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).map_err(addon)?;
        connections::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).map_err(addon)?;
        database::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).map_err(addon)?;
        servers::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state).map_err(addon)?;
        let pre = linker.instantiate_pre(component).map_err(addon)?;
        let serves = |contract: &str| manifest.provides.iter().any(|c| c.as_str() == contract);
        let serves_mail = serves("mail.store");
        Ok(Self {
            id: manifest.id.as_str().to_owned(),
            account: manifest.contributes.account.clone(),
            signs_in: account_bindings::AccountProviderPre::new(pre.clone()).map_err(addon)?,
            calendar: serves("calendar.store")
                .then(|| -> wasmtime::Result<_> {
                    Ok(CalendarPre {
                        store: calendar::GuestIndices::new(&pre)?,
                        reminders: reminders::GuestIndices::new(&pre).ok(),
                        objects: objects::GuestIndices::new(&pre).ok(),
                        guests: guests::GuestIndices::new(&pre).ok(),
                        pre: pre.clone(),
                    })
                })
                .transpose()
                .map_err(addon)?,
            tasks: serves("tasks.store")
                .then(|| tasks_bindings::TasksProviderPre::new(pre.clone()))
                .transpose()
                .map_err(addon)?,
            contacts: serves("contacts.store")
                .then(|| contacts_bindings::ContactsProviderPre::new(pre.clone()))
                .transpose()
                .map_err(addon)?,
            mail: serves_mail
                .then(|| -> wasmtime::Result<_> {
                    Ok(MailPre {
                        store: store::GuestIndices::new(&pre)?,
                        // Since provider 1.1; older components send text only.
                        html: html::GuestIndices::new(&pre).ok(),
                        // Since provider 1.2.
                        files: files::GuestIndices::new(&pre).ok(),
                        // Since provider 1.3.
                        sending: sending::GuestIndices::new(&pre).ok(),
                        // Since provider 1.4.
                        recipients: recipients::GuestIndices::new(&pre).ok(),
                        // Since provider 1.5.
                        headers: headers::GuestIndices::new(&pre).ok(),
                        // Since provider 1.6.
                        bodies: bodies::GuestIndices::new(&pre).ok(),
                        search: search::GuestIndices::new(&pre).ok(),
                        // Since provider 1.7.
                        embedded: embedded::GuestIndices::new(&pre).ok(),
                        // Since provider 1.8.
                        folders: folders::GuestIndices::new(&pre).ok(),
                        rules: rules::GuestIndices::new(&pre).ok(),
                        // Since provider 1.9.
                        data: data::GuestIndices::new(&pre).ok(),
                        watch: watch::GuestIndices::new(&pre).ok(),
                        // Since provider 1.11.
                        many_headers: many_headers::GuestIndices::new(&pre).ok(),
                        // Since provider 1.13.
                        find: find::GuestIndices::new(&pre).ok(),
                        source: source::GuestIndices::new(&pre).ok(),
                        // Since provider 1.14.
                        invitations: invitations::GuestIndices::new(&pre).ok(),
                        answers: answers::GuestIndices::new(&pre).ok(),
                        // Since provider 1.15.
                        meetings: meetings::GuestIndices::new(&pre).ok(),
                        pre,
                    })
                })
                .transpose()
                .map_err(addon)?,
            data: Arc::default(),
            limits,
            version: manifest.version.to_string(),
            provides: (manifest.provides.iter())
                .map(|c| c.as_str().to_owned())
                .collect(),
            hosts: manifest
                .network
                .iter()
                .map(|h| h.as_str().to_owned())
                .collect(),
        })
    }

    /// Keeps the add-on's database in `file`, encrypted with `key`, instead of in memory.
    pub(crate) fn keep_data_in(&mut self, file: PathBuf, key: [u8; 32]) {
        self.data = Arc::new(Mutex::new(AddonData {
            file: Some((file, key)),
            open: None,
        }));
    }

    /// Asks the provider whom fresh `credentials` at `server` belong to.
    pub(crate) async fn sign_in(
        &self,
        http: Arc<T>,
        server: &Url,
        credentials: Credentials,
    ) -> Result<account::SignedIn, Error> {
        // Fresh credentials need no renewing, so the store needs no account to save them to.
        let mut store = self.store(http, AccountId(String::new()), credentials, server.origin())?;
        store.data_mut().refreshed = true;
        let bindings = within(self.limits, self.signs_in.instantiate_async(&mut store)).await?;
        let call = bindings
            .dockpost_provider_account()
            .call_sign_in(&mut store, server.as_str());
        Ok(within(self.limits, call).await??)
    }

    fn store(
        &self,
        http: Arc<T>,
        account: AccountId,
        credentials: Credentials,
        origin: Origin,
    ) -> Result<Store<HostState<T>>, Error> {
        let mut origins = vec![origin];
        let mut domains = Vec::new();
        for (service, url) in credentials.servers() {
            if !matches!(service.as_str(), "caldav" | "carddav") {
                continue;
            }
            origins.push(url.origin());
            let listed = self.account.iter().flat_map(|a| &a.servers).filter(|s| {
                let url = |listed: &Option<String>| {
                    let listed = listed.as_deref().and_then(|l| Url::parse(l).ok());
                    listed.is_some_and(|l| l.origin() == url.origin())
                };
                url(&s.caldav) || url(&s.carddav)
            });
            domains.extend(listed.filter_map(|s| Some(s.dav_domain.as_ref()?.as_str().to_owned())));
        }
        let state = HostState {
            wasi: WasiCtx::builder().build(),
            table: ResourceTable::new(),
            http,
            account,
            credentials,
            refreshed: false,
            data: Arc::clone(&self.data),
            sending: Vec::new(),
            limits: MemoryLimit(self.limits.memory),
            grant: Grant {
                origins,
                domains,
                hosts: self.hosts.clone(),
            },
        };
        let mut store = Store::new(engine(), state);
        store.limiter(|state| &mut state.limits);
        store.set_fuel(self.limits.fuel).map_err(addon)?;
        // Long computations yield now and then, so they neither block the runtime nor
        // escape the time limit.
        store
            .fuel_async_yield_interval(Some(10_000_000))
            .map_err(addon)?;
        Ok(store)
    }

    /// A fresh instance serving `account`, holding its current credentials.
    pub(crate) async fn start(
        &self,
        http: Arc<T>,
        account: &Account,
    ) -> Result<Instance<T>, Error> {
        let pre = self
            .mail
            .as_ref()
            .ok_or_else(|| Error::Addon(format!("{} serves no mail", self.id)))?;
        let mut store = self.account_store(http, account).await?;
        let instance = within(self.limits, pre.pre.instantiate_async(&mut store)).await?;
        let mail = pre.store.load(&mut store, &instance).map_err(addon)?;
        let html = pre
            .html
            .as_ref()
            .map(|html| html.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let files = pre
            .files
            .as_ref()
            .map(|files| files.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let sending = pre
            .sending
            .as_ref()
            .map(|sending| sending.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let recipients = pre
            .recipients
            .as_ref()
            .map(|recipients| recipients.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let headers = pre
            .headers
            .as_ref()
            .map(|headers| headers.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let many_headers = pre
            .many_headers
            .as_ref()
            .map(|headers| headers.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let bodies = pre
            .bodies
            .as_ref()
            .map(|bodies| bodies.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let search = pre
            .search
            .as_ref()
            .map(|search| search.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let embedded = pre
            .embedded
            .as_ref()
            .map(|embedded| embedded.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let folders = pre
            .folders
            .as_ref()
            .map(|folders| folders.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let rules = pre
            .rules
            .as_ref()
            .map(|rules| rules.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let data = pre
            .data
            .as_ref()
            .map(|data| data.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let watch = pre
            .watch
            .as_ref()
            .map(|watch| watch.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let find = pre
            .find
            .as_ref()
            .map(|find| find.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let source = pre
            .source
            .as_ref()
            .map(|source| source.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let invitations = pre
            .invitations
            .as_ref()
            .map(|invitations| invitations.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let answers = pre
            .answers
            .as_ref()
            .map(|answers| answers.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let meetings = pre
            .meetings
            .as_ref()
            .map(|meetings| meetings.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        Ok(Instance {
            store,
            mail,
            html,
            files,
            sending,
            recipients,
            headers,
            many_headers,
            bodies,
            search,
            embedded,
            folders,
            rules,
            data,
            watch,
            find,
            source,
            invitations,
            answers,
            meetings,
            limits: self.limits,
            account: store::Account {
                remote_id: account.remote_id.clone(),
                server: account.server.clone(),
            },
        })
    }

    /// Makes it a provider from before 1.3, whatever its component exports.
    #[cfg(test)]
    pub(crate) fn forget_sending(&mut self) {
        if let Some(mail) = &mut self.mail {
            mail.sending = None;
            mail.recipients = None;
            mail.headers = None;
            mail.many_headers = None;
            mail.bodies = None;
            mail.search = None;
            mail.embedded = None;
            mail.folders = None;
            mail.rules = None;
            mail.data = None;
            mail.watch = None;
            mail.find = None;
            mail.source = None;
            mail.invitations = None;
            mail.answers = None;
            mail.meetings = None;
        }
        if let Some(calendar) = &mut self.calendar {
            calendar.reminders = None;
            calendar.objects = None;
            calendar.guests = None;
        }
    }

    /// Whether its accounts are at IMAP and SMTP servers.
    pub(crate) fn speaks_mail(&self) -> bool {
        let entry = self.account.as_ref();
        entry.is_some_and(|e| {
            e.discovery
                .contains(&dockpost_addon::Discovery::MailServers)
        })
    }

    /// Whether messages with files can go out through it.
    pub(crate) fn sends_files(&self) -> bool {
        self.mail.as_ref().is_some_and(|m| m.sending.is_some())
    }

    /// What views can offer beyond reading and writing mail.
    pub(crate) fn features(&self) -> Vec<&'static str> {
        let mail = self.mail.as_ref();
        [
            ("folders", mail.is_some_and(|m| m.folders.is_some())),
            ("rules", mail.is_some_and(|m| m.rules.is_some())),
            ("source", mail.is_some_and(|m| m.source.is_some())),
        ]
        .into_iter()
        .filter_map(|(name, has)| has.then_some(name))
        .collect()
    }

    /// Whether it hands out many bodies at once.
    pub(crate) fn serves_bodies(&self) -> bool {
        self.mail.as_ref().is_some_and(|m| m.bodies.is_some())
    }

    /// Whether its server can search the mail for words, or also by sender and the like.
    pub(crate) fn searches(&self, words_only: bool) -> bool {
        let can = |m: &MailPre<T>| m.find.is_some() || (words_only && m.search.is_some());
        self.mail.as_ref().is_some_and(can)
    }

    /// Whether the provider serves calendars, whatever its accounts offer.
    pub(crate) fn serves_calendars(&self) -> bool {
        self.calendar.is_some()
    }

    /// Whether its events can have reminders.
    pub(crate) fn reminds(&self) -> bool {
        self.calendar
            .as_ref()
            .is_some_and(|c| c.reminders.is_some())
    }

    /// Whether the core can put whole iCalendar objects into its calendars.
    pub(crate) fn keeps_objects(&self) -> bool {
        self.calendar.as_ref().is_some_and(|c| c.objects.is_some())
    }

    /// Whether its events can have guests, if somebody invites them.
    pub(crate) fn has_guests(&self) -> bool {
        self.calendar.as_ref().is_some_and(|c| c.guests.is_some())
    }

    /// Whether the core can write to guests through it.
    pub(crate) fn sends_meetings(&self) -> bool {
        self.mail.as_ref().is_some_and(|m| m.meetings.is_some())
    }

    /// Whether it can answer invitations.
    pub(crate) fn answers_invitations(&self) -> bool {
        self.mail.as_ref().is_some_and(|m| m.answers.is_some())
    }

    /// A fresh calendar instance serving `account`.
    pub(crate) async fn start_calendar(
        &self,
        http: Arc<T>,
        account: &Account,
    ) -> Result<CalendarInstance<T>, Error> {
        let pre = self
            .calendar
            .as_ref()
            .ok_or_else(|| Error::Addon(format!("{} serves no calendars", self.id)))?;
        let mut store = self.account_store(http, account).await?;
        let instance = within(self.limits, pre.pre.instantiate_async(&mut store)).await?;
        let calendars = pre.store.load(&mut store, &instance).map_err(addon)?;
        let reminders = pre
            .reminders
            .as_ref()
            .map(|reminders| reminders.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let objects = pre
            .objects
            .as_ref()
            .map(|objects| objects.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        let guests = pre
            .guests
            .as_ref()
            .map(|guests| guests.load(&mut store, &instance))
            .transpose()
            .map_err(addon)?;
        Ok(CalendarInstance {
            store,
            calendars,
            reminders,
            objects,
            guests,
            limits: self.limits,
            account: calendar::Account {
                remote_id: account.remote_id.clone(),
                server: account.server.clone(),
            },
        })
    }

    /// Whether the provider serves tasks, whatever its accounts offer.
    pub(crate) fn serves_tasks(&self) -> bool {
        self.tasks.is_some()
    }

    /// A fresh tasks instance serving `account`.
    pub(crate) async fn start_tasks(
        &self,
        http: Arc<T>,
        account: &Account,
    ) -> Result<TasksInstance<T>, Error> {
        let pre = self
            .tasks
            .as_ref()
            .ok_or_else(|| Error::Addon(format!("{} serves no tasks", self.id)))?;
        let mut store = self.account_store(http, account).await?;
        let bindings = within(self.limits, pre.instantiate_async(&mut store)).await?;
        Ok(TasksInstance {
            store,
            bindings,
            limits: self.limits,
            account: tasks::Account {
                remote_id: account.remote_id.clone(),
                server: account.server.clone(),
            },
        })
    }

    /// Whether the provider serves contacts, whatever its accounts offer.
    pub(crate) fn serves_contacts(&self) -> bool {
        self.contacts.is_some()
    }

    /// A fresh contacts instance serving `account`.
    pub(crate) async fn start_contacts(
        &self,
        http: Arc<T>,
        account: &Account,
    ) -> Result<ContactsInstance<T>, Error> {
        let pre = self
            .contacts
            .as_ref()
            .ok_or_else(|| Error::Addon(format!("{} serves no contacts", self.id)))?;
        let mut store = self.account_store(http, account).await?;
        let bindings = within(self.limits, pre.instantiate_async(&mut store)).await?;
        Ok(ContactsInstance {
            store,
            bindings,
            limits: self.limits,
            account: contacts::Account {
                remote_id: account.remote_id.clone(),
                server: account.server.clone(),
            },
        })
    }

    /// A store holding the account's current credentials, reaching only its origin.
    async fn account_store(
        &self,
        http: Arc<T>,
        account: &Account,
    ) -> Result<Store<HostState<T>>, Error> {
        let credentials = credentials(&*http, &account.id, false).await?;
        let origin = Url::parse(&account.server)
            .map_err(|_| Error::InvalidServer(account.server.clone()))?
            .origin();
        self.store(http, account.id.clone(), credentials, origin)
    }
}

/// One running calendar provider instance for one account.
pub(crate) struct CalendarInstance<T: Transport> {
    store: Store<HostState<T>>,
    calendars: calendar::Guest,
    reminders: Option<reminders::Guest>,
    /// Only for providers that keep iCalendar objects.
    objects: Option<objects::Guest>,
    guests: Option<guests::Guest>,
    account: calendar::Account,
    limits: Limits,
}

/// What a calendar sync brings, without what an older provider does not know.
pub(crate) struct CalendarChanges {
    pub(crate) changes: calendar::Changes,
    pub(crate) reminders: Vec<(String, Vec<u32>)>,
    pub(crate) meetings: Vec<guests::Meeting>,
    /// Whether the server invites guests; none if its events cannot have any.
    pub(crate) invites: Option<bool>,
}

impl<T: Transport> CalendarInstance<T> {
    pub(crate) async fn sync(
        &mut self,
        state: Option<&str>,
        window: calendar::Span,
    ) -> Result<CalendarChanges, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let minutes = |reminders: Vec<reminders::Reminders>| {
            let reminders = reminders.into_iter();
            reminders.map(|r| (r.event, r.minutes)).collect()
        };
        if let Some(guests) = &self.guests {
            let call = guests.call_sync(&mut self.store, &self.account, state, window);
            let synced = within(self.limits, call).await??;
            return Ok(CalendarChanges {
                changes: synced.changes,
                reminders: minutes(synced.reminders),
                meetings: synced.meetings,
                invites: Some(synced.invites),
            });
        }
        let without = |changes, reminders| CalendarChanges {
            changes,
            reminders,
            meetings: Vec::new(),
            invites: None,
        };
        let Some(reminders) = &self.reminders else {
            let calendars = &self.calendars;
            let call = calendars.call_sync(&mut self.store, &self.account, state, window);
            return Ok(without(within(self.limits, call).await??, Vec::new()));
        };
        let call = reminders.call_sync(&mut self.store, &self.account, state, window);
        let synced = within(self.limits, call).await??;
        Ok(without(synced.changes, minutes(synced.reminders)))
    }

    pub(crate) async fn create(
        &mut self,
        details: &calendar::Details,
        minutes: Option<&[u32]>,
        invited: Option<&guests::Invited>,
    ) -> Result<String, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        if let Some(guests) = &self.guests {
            let (store, account) = (&mut self.store, &self.account);
            let call = guests.call_create(store, account, details, minutes, invited);
            return Ok(within(self.limits, call).await??);
        }
        let Some(reminders) = &self.reminders else {
            no_reminders(minutes)?;
            let call = (self.calendars).call_create(&mut self.store, &self.account, details);
            return Ok(within(self.limits, call).await??);
        };
        let call = reminders.call_create(&mut self.store, &self.account, details, minutes);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn update(
        &mut self,
        event: &str,
        details: &calendar::Details,
        minutes: Option<&[u32]>,
        invited: Option<&guests::Invited>,
        scope: calendar::Scope,
    ) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let (store, account) = (&mut self.store, &self.account);
        if let Some(guests) = &self.guests {
            let call = guests.call_update(store, account, event, details, minutes, invited, scope);
            return Ok(within(self.limits, call).await??);
        }
        let Some(reminders) = &self.reminders else {
            no_reminders(minutes)?;
            let call = (self.calendars).call_update(store, account, event, details, scope);
            return Ok(within(self.limits, call).await??);
        };
        let call = reminders.call_update(store, account, event, details, minutes, scope);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove(
        &mut self,
        event: &str,
        scope: calendar::Scope,
    ) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let calendars = &self.calendars;
        let call = calendars.call_remove(&mut self.store, &self.account, event, scope);
        Ok(within(self.limits, call).await??)
    }

    /// The iCalendar object this event is in.
    pub(crate) async fn object_of(&mut self, event: &str) -> Result<Option<String>, Error> {
        let guests = self.guests.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = guests.call_object(&mut self.store, &self.account, event);
        Ok(within(self.limits, call).await??)
    }

    /// The iCalendar object with this `UID`.
    pub(crate) async fn object(&mut self, uid: &str) -> Result<Option<String>, Error> {
        let objects = self.objects.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = objects.call_get(&mut self.store, &self.account, uid);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn put_object(
        &mut self,
        calendar: &str,
        uid: &str,
        data: &str,
    ) -> Result<(), Error> {
        let objects = self.objects.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = objects.call_put(&mut self.store, &self.account, calendar, uid, data);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove_object(&mut self, uid: &str) -> Result<(), Error> {
        let objects = self.objects.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = objects.call_remove(&mut self.store, &self.account, uid);
        Ok(within(self.limits, call).await??)
    }
}

fn no_reminders(minutes: Option<&[u32]>) -> Result<(), Error> {
    match minutes {
        Some([_, ..]) => Err(Error::InvalidParams(
            "this account's events have no reminders".into(),
        )),
        _ => Ok(()),
    }
}

/// One running tasks provider instance for one account.
pub(crate) struct TasksInstance<T: Transport> {
    store: Store<HostState<T>>,
    bindings: tasks_bindings::TasksProvider,
    account: tasks::Account,
    limits: Limits,
}

impl<T: Transport> TasksInstance<T> {
    pub(crate) async fn sync(&mut self, state: Option<&str>) -> Result<tasks::Changes, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_tasks_store();
        let call = store.call_sync(&mut self.store, &self.account, state);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn create(&mut self, details: &tasks::Details) -> Result<String, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_tasks_store();
        let call = store.call_create(&mut self.store, &self.account, details);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn update(
        &mut self,
        list: &str,
        task: &str,
        details: &tasks::Details,
    ) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_tasks_store();
        let call = store.call_update(&mut self.store, &self.account, list, task, details);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove(&mut self, list: &str, task: &str) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_tasks_store();
        let call = store.call_remove(&mut self.store, &self.account, list, task);
        Ok(within(self.limits, call).await??)
    }
}

/// One running contacts provider instance for one account.
pub(crate) struct ContactsInstance<T: Transport> {
    store: Store<HostState<T>>,
    bindings: contacts_bindings::ContactsProvider,
    account: contacts::Account,
    limits: Limits,
}

impl<T: Transport> ContactsInstance<T> {
    pub(crate) async fn sync(&mut self, state: Option<&str>) -> Result<contacts::Changes, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_contacts_store();
        let call = store.call_sync(&mut self.store, &self.account, state);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn create(&mut self, book: &str, person: Person) -> Result<String, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_contacts_store();
        let person = person.into();
        let call = store.call_create(&mut self.store, &self.account, book, &person);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn update(
        &mut self,
        contact: &str,
        person: Person,
        changed: contacts::Fields,
    ) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_contacts_store();
        let person = person.into();
        let call = store.call_update(&mut self.store, &self.account, contact, &person, changed);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove(&mut self, contact: &str) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = self.bindings.dockpost_provider_contacts_store();
        let call = store.call_remove(&mut self.store, &self.account, contact);
        Ok(within(self.limits, call).await??)
    }
}

impl contacts::AddressBook {
    pub(crate) fn into_model(self, account: &AccountId) -> AddressBook {
        AddressBook {
            account: account.clone(),
            remote_id: self.id,
            name: self.name,
            is_default: self.is_default,
            read_only: self.read_only,
        }
    }
}

impl contacts::Contact {
    pub(crate) fn into_model(self, account: &AccountId) -> Contact {
        let entries = |list: Vec<contacts::Entry>| {
            let entry = |e: contacts::Entry| Entry {
                id: e.id,
                label: e.label.into(),
                value: e.value,
            };
            list.into_iter().map(entry).collect()
        };
        let person = self.person;
        let addresses = person.addresses.into_iter().map(|a| Postal {
            id: a.id,
            label: a.label.into(),
            street: a.street,
            postcode: a.postcode,
            town: a.town,
            region: a.region,
            country: a.country,
        });
        // What is no day cannot be shown, but it is there.
        let odd = !person.birthday.is_empty() && !is_birthday(&person.birthday);
        Contact {
            account: account.clone(),
            remote_id: self.id,
            book: self.book,
            person: Person {
                name: person.name,
                given: person.given,
                surname: person.surname,
                company: person.company,
                job_title: person.job_title,
                emails: entries(person.emails),
                phones: entries(person.phones),
                addresses: addresses.collect(),
                birthday: if odd { String::new() } else { person.birthday },
                notes: person.notes,
            },
            more: self.more || odd,
        }
    }
}

impl From<Person> for contacts::Person {
    fn from(person: Person) -> Self {
        let entries = |list: Vec<Entry>| {
            let entry = |e: Entry| contacts::Entry {
                id: e.id,
                label: e.label.into(),
                value: e.value,
            };
            list.into_iter().map(entry).collect()
        };
        let addresses = person.addresses.into_iter().map(|a| contacts::Postal {
            id: a.id,
            label: a.label.into(),
            street: a.street,
            postcode: a.postcode,
            town: a.town,
            region: a.region,
            country: a.country,
        });
        Self {
            name: person.name,
            given: person.given,
            surname: person.surname,
            company: person.company,
            job_title: person.job_title,
            emails: entries(person.emails),
            phones: entries(person.phones),
            addresses: addresses.collect(),
            birthday: person.birthday,
            notes: person.notes,
        }
    }
}

impl From<contacts::Label> for Label {
    fn from(label: contacts::Label) -> Self {
        match label {
            contacts::Label::Home => Self::Home,
            contacts::Label::Work => Self::Work,
            contacts::Label::Mobile => Self::Mobile,
            contacts::Label::Other => Self::Other,
        }
    }
}

impl From<Label> for contacts::Label {
    fn from(label: Label) -> Self {
        match label {
            Label::Home => Self::Home,
            Label::Work => Self::Work,
            Label::Mobile => Self::Mobile,
            Label::Other => Self::Other,
        }
    }
}

impl tasks::TaskList {
    pub(crate) fn into_model(self, account: &AccountId) -> TaskList {
        TaskList {
            account: account.clone(),
            remote_id: self.id,
            name: self.name,
            is_default: self.is_default,
        }
    }
}

impl tasks::Task {
    pub(crate) fn into_model(self, account: &AccountId) -> Result<Task, Error> {
        let due = self
            .due
            .map(|d| d.parse::<Date>())
            .transpose()
            .map_err(|_| Error::Provider(format!("task {} has an invalid due day", self.id)))?;
        Ok(Task {
            account: account.clone(),
            remote_id: self.id,
            list: self.list_id,
            title: self.title,
            notes: self.notes,
            due,
            done: self.done,
            important: self.important,
        })
    }
}

impl calendar::Calendar {
    pub(crate) fn into_model(self, account: &AccountId) -> Calendar {
        Calendar {
            account: account.clone(),
            remote_id: self.id,
            name: self.name,
            color: self.color,
            is_default: self.is_default,
            read_only: self.read_only,
        }
    }
}

impl calendar::Time {
    pub(crate) fn into_model(self) -> Result<EventTime, String> {
        Ok(match self {
            calendar::Time::AllDay(days) => {
                let date = |text: &str| text.parse::<Date>().map_err(|_| text.to_owned());
                EventTime::AllDay {
                    start: date(&days.start)?,
                    end: date(&days.end)?,
                }
            }
            calendar::Time::Timed(span) => {
                let instant = |ms| Timestamp::from_millisecond(ms).map_err(|_| ms.to_string());
                EventTime::Timed {
                    start: instant(span.start)?,
                    end: instant(span.end)?,
                }
            }
        })
    }

    pub(crate) fn from_model(time: EventTime) -> Self {
        match time {
            EventTime::AllDay { start, end } => calendar::Time::AllDay(calendar::Days {
                start: start.to_string(),
                end: end.to_string(),
            }),
            EventTime::Timed { start, end } => calendar::Time::Timed(calendar::Span {
                start: start.as_millisecond(),
                end: end.as_millisecond(),
            }),
        }
    }
}

impl calendar::Event {
    pub(crate) fn into_model(self, account: &AccountId) -> Result<Event, Error> {
        let time = self.time.into_model().map_err(|bad| {
            Error::Provider(format!("event {} has an invalid time: {bad}", self.id))
        })?;
        Ok(Event {
            account: account.clone(),
            remote_id: self.id,
            calendar: self.calendar,
            series: self.series,
            title: self.title,
            location: self.location,
            description: self.description,
            time,
            time_zone: self.time_zone,
            busy: self.busy,
        })
    }
}

fn add_wasi_basics<T: WasiView>(linker: &mut Linker<T>) -> wasmtime::Result<()> {
    use wasmtime_wasi::cli::{WasiCli, WasiCliView};
    use wasmtime_wasi::p2::bindings::{cli, random};
    use wasmtime_wasi::random::WasiRandom;

    // Clocks, random and the standard streams, which Rust's std imports on wasm32-wasip2.
    wasmtime_wasi::p2::add_to_linker_proxy_interfaces_async(linker)?;
    random::insecure::add_to_linker::<T, WasiRandom>(linker, |t| t.ctx().ctx.random())?;
    random::insecure_seed::add_to_linker::<T, WasiRandom>(linker, |t| t.ctx().ctx.random())?;
    cli::environment::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    cli::exit::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    cli::terminal_input::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    cli::terminal_output::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    cli::terminal_stdin::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    cli::terminal_stdout::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    cli::terminal_stderr::add_to_linker::<T, WasiCli>(linker, T::cli)?;
    Ok(())
}

/// One running provider instance for one account.
pub(crate) struct Instance<T: Transport> {
    store: Store<HostState<T>>,
    mail: store::Guest,
    /// Only for providers that send HTML.
    html: Option<html::Guest>,
    /// Only for providers that serve attachments.
    files: Option<files::Guest>,
    /// Only for providers that send files.
    sending: Option<sending::Guest>,
    /// Only for providers that name all recipients.
    recipients: Option<recipients::Guest>,
    /// Only for providers that hand out headers.
    headers: Option<headers::Guest>,
    /// Only for providers that hand out the headers of many emails at once.
    many_headers: Option<many_headers::Guest>,
    /// Only for providers that hand out many bodies at once.
    bodies: Option<bodies::Guest>,
    /// Only for providers whose server can search.
    search: Option<search::Guest>,
    /// Only for providers that name the images inside a message.
    embedded: Option<embedded::Guest>,
    /// Only for providers whose folders can be changed.
    folders: Option<folders::Guest>,
    /// Only for providers whose server sorts mail by rules.
    rules: Option<rules::Guest>,
    /// Only for providers whose attachments have no URL.
    data: Option<data::Guest>,
    /// Only for providers that wait for news themselves.
    watch: Option<watch::Guest>,
    /// Only for providers whose server searches by more than words.
    find: Option<find::Guest>,
    /// Only for providers that hand out a message as it was sent.
    source: Option<source::Guest>,
    /// Only for providers that find invitations.
    invitations: Option<invitations::Guest>,
    /// Only for providers that answer them.
    answers: Option<answers::Guest>,
    meetings: Option<meetings::Guest>,
    account: store::Account,
    limits: Limits,
}

pub(crate) use embedded::Image;
pub(crate) use files::Attachment;
pub(crate) use invitations::{Answer, Invitation as Found, News as Freshness, Served};
pub(crate) use recipients::Addressees;
pub(crate) use rules::{Rule, Rules};
pub(crate) use sending::File;
pub(crate) use store::{Changes, EmailUpdate, MessageBody, Outgoing, States};
pub(crate) use watch::News;

impl<T: Transport> Instance<T> {
    pub(crate) async fn sync(&mut self, states: &States) -> Result<Changes, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = &self.mail;
        let call = store.call_sync(&mut self.store, &self.account, states);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn push_url(&mut self) -> Result<Option<Url>, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = &self.mail;
        let call = store.call_push_url(&mut self.store, &self.account);
        let url = within(self.limits, call).await??;
        url.map(|url| Url::parse(&url).map_err(|_| Error::InvalidServer(url)))
            .transpose()
    }

    pub(crate) async fn is_change(&mut self, event: &str, data: &str) -> Result<bool, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = &self.mail;
        let call = store.call_is_change(&mut self.store, &self.account, event, data);
        within(self.limits, call).await
    }

    pub(crate) async fn body(&mut self, email: &str) -> Result<Option<MessageBody>, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = &self.mail;
        let call = store.call_body(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn update(&mut self, email: &str, update: &EmailUpdate) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = &self.mail;
        let call = store.call_update(&mut self.store, &self.account, email, update);
        Ok(within(self.limits, call).await??)
    }

    /// Saves a draft; its `html` goes along if the provider sends HTML, else the text alone.
    pub(crate) async fn save_draft(
        &mut self,
        message: &Outgoing,
        html: Option<&str>,
    ) -> Result<String, Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        Ok(match (html, &self.html) {
            (Some(body), Some(sends_html)) => {
                let call =
                    sends_html.call_save_draft(&mut self.store, &self.account, message, body);
                within(self.limits, call).await??
            }
            _ => {
                let call = self
                    .mail
                    .call_save_draft(&mut self.store, &self.account, message);
                within(self.limits, call).await??
            }
        })
    }

    /// Sends a message; its `html` goes along if the provider sends HTML, else the text alone.
    pub(crate) async fn submit(
        &mut self,
        message: &Outgoing,
        html: Option<&str>,
    ) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        match (html, &self.html) {
            (Some(body), Some(sends_html)) => {
                let call = sends_html.call_submit(&mut self.store, &self.account, message, body);
                Ok(within(self.limits, call).await??)
            }
            _ => {
                let call = self
                    .mail
                    .call_submit(&mut self.store, &self.account, message);
                Ok(within(self.limits, call).await??)
            }
        }
    }

    /// Sends a message with files: makes the uploads the provider names, until it says the
    /// message is sent. `read` returns bytes of the file at an index, from a start to an end.
    pub(crate) async fn submit_files(
        &mut self,
        message: &Outgoing,
        html: Option<&str>,
        files: &[File],
        read: impl Fn(usize, u64, u64) -> Result<Vec<u8>, Error>,
    ) -> Result<(), Error> {
        let Some(sending) = &self.sending else {
            return Err(Error::FilesUnsupported);
        };
        let mut limits = self.limits;
        // ponytail: held in memory, 50 MB at most; stream them from the cache if that hurts.
        if !self.store.data().credentials.servers().is_empty() {
            let all = files.iter().enumerate().map(|(i, f)| read(i, 0, f.size));
            self.store.data_mut().sending = all.collect::<Result<_, _>>()?;
            // The upload is part of the call: once to send, once into Sent, a third more as base64.
            let bytes = files.iter().map(|f| f.size).sum::<u64>() * 8 / 3;
            limits.time += Duration::from_secs(bytes / SLOWEST_UPLOAD);
        }
        let mut answer = None;
        for _ in 0..MAX_UPLOADS {
            self.store.set_fuel(self.limits.fuel).map_err(addon)?;
            let call = sending.call_submit(
                &mut self.store,
                &self.account,
                message,
                html,
                files,
                answer.as_ref(),
            );
            let upload = match within(limits, call).await?? {
                sending::Step::Sent => return Ok(()),
                sending::Step::Upload(upload) => upload,
            };
            let body = upload_body(&upload.body, files, &read)?;
            let response = self
                .store
                .data_mut()
                .request(
                    Method::Other(upload.method),
                    &upload.url,
                    upload.headers,
                    Some(Body::Upload(body)),
                )
                .await
                .map_err(|e| match e {
                    http::Error::NotPermitted(reason) => Error::NotPermitted(reason),
                    http::Error::Failed(reason) => Error::Unreachable(reason),
                })?;
            answer = Some(sending::Answer {
                state: upload.state,
                status: response.status,
                headers: response.headers,
                body: response.body,
            });
        }
        Err(Error::Provider(format!(
            "the provider needs more than {MAX_UPLOADS} uploads for one message"
        )))
    }

    /// The email's attachments; none if the provider serves no attachments.
    pub(crate) async fn attachments(&mut self, email: &str) -> Result<Vec<Attachment>, Error> {
        let Some(files) = &self.files else {
            return Ok(Vec::new());
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = files.call_attachments(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    /// The bytes of an attachment without a URL, `limit` at most.
    pub(crate) async fn attachment_data(
        &mut self,
        email: &str,
        attachment: &str,
        limit: usize,
    ) -> Result<Vec<u8>, Error> {
        let data = self.data.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = data.call_open(&mut self.store, &self.account, email, attachment);
        let reader = within(self.limits, call).await??;
        let readers = data.reader();
        let mut bytes = Vec::new();
        loop {
            self.store.set_fuel(self.limits.fuel).map_err(addon)?;
            let call = readers.call_next(&mut self.store, reader);
            let next = within(self.limits, call).await??;
            if next.is_empty() {
                break;
            }
            if bytes.len() + next.len() > limit {
                return Err(Error::Http(HttpError(format!("larger than {limit} bytes"))));
            }
            bytes.extend(next);
        }
        let _ = reader.resource_drop_async(&mut self.store).await;
        Ok(bytes)
    }

    /// Whether the provider waits for news itself.
    pub(crate) fn watches(&self) -> bool {
        self.watch.is_some()
    }

    pub(crate) async fn wait(&mut self) -> Result<News, Error> {
        let watch = self.watch.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let limits = Limits {
            time: MAX_WAIT,
            ..self.limits
        };
        let call = watch.call_wait(&mut self.store, &self.account);
        Ok(within(limits, call).await??)
    }

    /// The images inside the email; none if the provider cannot tell.
    pub(crate) async fn images(&mut self, email: &str) -> Result<Vec<Image>, Error> {
        let Some(embedded) = &self.embedded else {
            return Ok(Vec::new());
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = embedded.call_images(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn create_folder(
        &mut self,
        name: &str,
        parent: Option<&str>,
    ) -> Result<String, Error> {
        let folders = self.folders.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = folders.call_create(&mut self.store, &self.account, name, parent);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn rename_folder(&mut self, mailbox: &str, name: &str) -> Result<(), Error> {
        let folders = self.folders.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = folders.call_rename(&mut self.store, &self.account, mailbox, name);
        Ok(within(self.limits, call).await??)
    }

    /// Returns the ID it has there.
    pub(crate) async fn move_folder(
        &mut self,
        mailbox: &str,
        parent: Option<&str>,
    ) -> Result<String, Error> {
        let folders = self.folders.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = folders.call_reparent(&mut self.store, &self.account, mailbox, parent);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove_folder(&mut self, mailbox: &str) -> Result<(), Error> {
        let folders = self.folders.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = folders.call_remove(&mut self.store, &self.account, mailbox);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn rules(&mut self) -> Result<Rules, Error> {
        let rules = self.rules.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = rules.call_all(&mut self.store, &self.account);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn save_rule(&mut self, rule: &Rule) -> Result<(), Error> {
        let rules = self.rules.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = rules.call_save(&mut self.store, &self.account, rule);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove_rule(&mut self, id: &str) -> Result<(), Error> {
        let rules = self.rules.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = rules.call_remove(&mut self.store, &self.account, id);
        Ok(within(self.limits, call).await??)
    }

    /// Whom the email went to; `None` if the provider cannot tell or no longer has it.
    pub(crate) async fn recipients(&mut self, email: &str) -> Result<Option<Addressees>, Error> {
        let Some(recipients) = &self.recipients else {
            return Ok(None);
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = recipients.call_recipients(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    /// The email's raw headers of these names; none if the provider cannot tell.
    pub(crate) async fn headers(
        &mut self,
        email: &str,
        names: &[&str],
    ) -> Result<Vec<(String, String)>, Error> {
        let Some(headers) = &self.headers else {
            return Ok(Vec::new());
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        let call = headers.call_headers(&mut self.store, &self.account, email, &names);
        Ok(within(self.limits, call).await??)
    }

    /// The headers of these names, by email ID; emails the server no longer has are missing.
    pub(crate) async fn headers_of_many(
        &mut self,
        emails: &[String],
        names: &[&str],
    ) -> Result<Vec<(String, Vec<(String, String)>)>, Error> {
        if let Some(headers) = &self.many_headers {
            self.store.set_fuel(self.limits.fuel).map_err(addon)?;
            let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
            let call = headers.call_headers(&mut self.store, &self.account, emails, &names);
            return Ok(within(self.limits, call).await??);
        }
        // ponytail: one after the other; providers from before 1.11 are the only ones to need it.
        let mut all = Vec::new();
        for email in emails {
            match self.headers(email, names).await {
                Ok(headers) => all.push((email.clone(), headers)),
                Err(error) if error.is_temporary() => return Err(error),
                Err(_) => {}
            }
        }
        Ok(all)
    }

    /// The bodies of these emails by ID; none if the provider hands them out one by one.
    pub(crate) async fn bodies(
        &mut self,
        emails: &[String],
    ) -> Result<Vec<(String, MessageBody)>, Error> {
        let Some(bodies) = &self.bodies else {
            return Ok(Vec::new());
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = bodies.call_bodies(&mut self.store, &self.account, emails);
        Ok(within(self.limits, call).await??)
    }

    /// The newest emails with all these words on the server; none if it cannot search.
    pub(crate) async fn search(
        &mut self,
        words: &[String],
        limit: u32,
    ) -> Result<Vec<store::Email>, Error> {
        let Some(search) = &self.search else {
            return Ok(Vec::new());
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = search.call_search(&mut self.store, &self.account, words, limit);
        Ok(within(self.limits, call).await??)
    }

    /// The newest emails on the server that fit; none if it cannot search like this.
    pub(crate) async fn find(
        &mut self,
        query: &find::Query,
        limit: u32,
    ) -> Result<Vec<store::Email>, Error> {
        let Some(find) = &self.find else {
            return self.search(&query.words, limit).await;
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = find.call_find(&mut self.store, &self.account, query, limit);
        Ok(within(self.limits, call).await??)
    }

    /// Where the message is as it was sent, or the message; none if the server no longer has it.
    pub(crate) async fn source(&mut self, email: &str) -> Result<Option<source::Location>, Error> {
        let source = self.source.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = source.call_source(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    /// The invitation in an email; none if the provider cannot tell.
    pub(crate) async fn invitation(&mut self, email: &str) -> Result<Option<Found>, Error> {
        let Some(invitations) = &self.invitations else {
            return Ok(None);
        };
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = invitations.call_find(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn answer(
        &mut self,
        email: &str,
        answer: Answer,
        message: &Outgoing,
        reply: &str,
    ) -> Result<(), Error> {
        let answers = self.answers.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let (store, account) = (&mut self.store, &self.account);
        let call = answers.call_send(store, account, email, answer, message, reply);
        Ok(within(self.limits, call).await??)
    }

    /// Sends a message to the guests of a meeting, `calendar` with it.
    pub(crate) async fn submit_meeting(
        &mut self,
        message: &Outgoing,
        calendar: &str,
    ) -> Result<(), Error> {
        let meetings = self.meetings.as_ref().ok_or(Error::Unsupported)?;
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let call = meetings.call_send(&mut self.store, &self.account, message, calendar);
        Ok(within(self.limits, call).await??)
    }

    pub(crate) async fn remove(&mut self, email: &str) -> Result<(), Error> {
        self.store.set_fuel(self.limits.fuel).map_err(addon)?;
        let store = &self.mail;
        let call = store.call_remove(&mut self.store, &self.account, email);
        Ok(within(self.limits, call).await??)
    }

    /// The `Authorization` header for a request the core makes on the add-on's behalf.
    pub(crate) fn authorization(&self, url: &Url) -> Result<Option<String>, Error> {
        let state = self.store.data();
        match state.grant.check(url).map_err(Error::NotPermitted)? {
            Access::Account => Ok(Some(state.credentials.authorization())),
            Access::Public => Ok(None),
        }
    }
}

/// Puts an upload's body together from its parts.
fn upload_body(
    parts: &[sending::Part],
    files: &[File],
    read: impl Fn(usize, u64, u64) -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    use base64::Engine as _;

    let invalid = |reason: &str| Error::Provider(format!("the provider's upload {reason}"));
    let mut total = 0_u64;
    for part in parts {
        total = total.saturating_add(match part {
            sending::Part::Text(text) => text.len() as u64,
            sending::Part::Bytes(range) | sending::Part::Base64(range) => {
                let size = files.get(range.index as usize).map(|f| f.size);
                if range.start > range.end || size.is_none_or(|size| range.end > size) {
                    return Err(invalid("names bytes no file has"));
                }
                range.end - range.start
            }
        });
    }
    if total > MAX_UPLOAD {
        return Err(invalid("is too large"));
    }
    let mut body = Vec::new();
    for part in parts {
        match part {
            sending::Part::Text(text) => body.extend_from_slice(text.as_bytes()),
            sending::Part::Bytes(r) => {
                body.append(&mut read(r.index as usize, r.start, r.end)?);
            }
            sending::Part::Base64(r) => {
                let bytes = read(r.index as usize, r.start, r.end)?;
                let text = base64::engine::general_purpose::STANDARD.encode(bytes);
                body.extend_from_slice(text.as_bytes());
            }
        }
    }
    Ok(body)
}

impl From<account::Error> for Error {
    fn from(error: account::Error) -> Self {
        match error {
            account::Error::Unauthorized => Error::Unauthorized,
            account::Error::Redirected(to) => Error::CrossOriginRedirect(to),
            account::Error::NotPermitted(reason) => Error::NotPermitted(reason),
            account::Error::Unreachable(reason) => Error::Unreachable(reason),
            account::Error::Failed(reason) => Error::Provider(reason),
        }
    }
}

/// Every store fails the same way.
impl From<store::Error> for Error {
    fn from(error: store::Error) -> Self {
        match error {
            store::Error::Unauthorized => Error::Unauthorized,
            store::Error::NotPermitted(reason) => Error::NotPermitted(reason),
            store::Error::Unreachable(reason) => Error::Unreachable(reason),
            store::Error::Failed(reason) => Error::Provider(reason),
        }
    }
}

/// Where an add-on's requests may go.
struct Grant {
    /// The account's own origin and those of its DAV servers: requests there carry its
    /// credentials.
    origins: Vec<Origin>,
    /// Hosts below these domains get them as well (ADR 24).
    domains: Vec<String>,
    /// The manifest's hosts: requests there carry no credentials.
    hosts: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Access {
    Account,
    Public,
}

/// Whether `host` is a host below `domain`.
fn below(host: &str, domain: &str) -> bool {
    let rest = host.strip_suffix(domain);
    rest.is_some_and(|rest| rest.len() > 1 && rest.ends_with('.'))
}

impl Grant {
    fn check(&self, url: &Url) -> Result<Access, String> {
        let refused = || {
            // Not the whole URL: it can carry a token, such as an upload session's.
            let origin = url.origin().ascii_serialization();
            format!("the provider may not reach {origin}")
        };
        ensure_secure(url).map_err(|_| refused())?;
        if self.origins.contains(&url.origin()) {
            return Ok(Access::Account);
        }
        match url.host_str() {
            Some(host)
                if url.scheme() == "https" && self.domains.iter().any(|d| below(host, d)) =>
            {
                Ok(Access::Account)
            }
            Some(host) if url.scheme() == "https" && self.hosts.iter().any(|h| h == host) => {
                Ok(Access::Public)
            }
            _ => Err(refused()),
        }
    }
}

struct HostState<T> {
    wasi: WasiCtx,
    table: ResourceTable,
    http: Arc<T>,
    account: AccountId,
    credentials: Credentials,
    refreshed: bool,
    data: Arc<Mutex<AddonData>>,
    /// The files of the message being sent, for `connections`.
    sending: Vec<Vec<u8>>,
    limits: MemoryLimit,
    grant: Grant,
}

impl<T: Transport> connections::Host for HostState<T> {
    async fn address(&mut self) -> String {
        match &self.credentials {
            Credentials::Basic { address, .. } | Credentials::OAuth { address, .. } => {
                address.clone()
            }
        }
    }

    async fn open(&mut self, service: String) -> Result<Resource<Connection>, connections::Error> {
        let connection = connect(&*self.http, &service, &self.account, &self.credentials).await?;
        self.table
            .push(connection)
            .map_err(|e| connections::Error::Failed(e.to_string()))
    }
}

impl<T: Transport> servers::Host for HostState<T> {
    async fn url(&mut self, service: String) -> Option<String> {
        let dav = |name: &str| matches!(name, "caldav" | "carddav");
        let servers = self.credentials.servers().iter();
        let mut found = servers.filter(|(name, _)| dav(name) && *name == service);
        found.next().map(|(_, url)| url.to_string())
    }
}

impl<T: Transport> connections::HostConnection for HostState<T> {
    async fn read(
        &mut self,
        connection: Resource<Connection>,
        wait: u32,
    ) -> Result<Option<Vec<u8>>, connections::Error> {
        let connection = self.table.get_mut(&connection).map_err(closed)?;
        connection
            .read(Duration::from_millis(wait.into()))
            .await
            .map_err(connections::Error::Failed)
    }

    async fn write(
        &mut self,
        connection: Resource<Connection>,
        parts: Vec<connections::Part>,
    ) -> Result<(), connections::Error> {
        let connection = self.table.get_mut(&connection).map_err(closed)?;
        for part in parts {
            let text;
            let bytes = match &part {
                connections::Part::Bytes(bytes) => bytes.as_slice(),
                connections::Part::File(range) => {
                    let file = usize::try_from(range.start)
                        .ok()
                        .zip(usize::try_from(range.end).ok())
                        .and_then(|(start, end)| {
                            self.sending.get(range.index as usize)?.get(start..end)
                        })
                        .ok_or_else(|| {
                            let reason = "the provider names bytes no file has";
                            connections::Error::NotPermitted(reason.to_owned())
                        })?;
                    text = base64_lines(file);
                    text.as_bytes()
                }
            };
            connection
                .write(bytes)
                .await
                .map_err(connections::Error::Failed)?;
        }
        Ok(())
    }

    async fn drop(&mut self, connection: Resource<Connection>) -> wasmtime::Result<()> {
        self.table.delete(connection)?;
        Ok(())
    }
}

fn closed(error: wasmtime::component::ResourceTableError) -> connections::Error {
    connections::Error::Failed(error.to_string())
}

/// An add-on's database, opened on first use: in its file once the core knows where,
/// else in memory.
#[derive(Default)]
pub(crate) struct AddonData {
    file: Option<(PathBuf, [u8; 32])>,
    open: Option<AddonDatabase>,
}

impl AddonData {
    fn database(&mut self) -> Result<&AddonDatabase, String> {
        if self.open.is_none() {
            let database = match &self.file {
                Some((path, key)) => {
                    if let Some(dir) = path.parent() {
                        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    }
                    AddonDatabase::open(path, key)
                }
                None => AddonDatabase::open_in_memory(),
            };
            self.open = Some(database.map_err(|e| e.to_string())?);
        }
        Ok(self.open.as_ref().expect("opened above"))
    }
}

// ponytail: statements run on the async worker; they are bounded to five seconds, move
// them to spawn_blocking if add-ons start waiting on each other.
impl<T: Transport> database::Host for HostState<T> {
    async fn execute(&mut self, sql: String, params: Vec<database::Value>) -> Result<u64, String> {
        let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        data.database()?
            .execute(&sql, &values(params))
            .map_err(|e| e.to_string())
    }

    async fn query(
        &mut self,
        sql: String,
        params: Vec<database::Value>,
    ) -> Result<database::Rows, String> {
        let mut data = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = data
            .database()?
            .query(&sql, &values(params))
            .map_err(|e| e.to_string())?;
        Ok(database::Rows {
            columns: rows.columns,
            rows: rows
                .rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|value| match value {
                            dockpost_cache::Value::Null => database::Value::Null,
                            dockpost_cache::Value::Integer(i) => database::Value::Integer(i),
                            dockpost_cache::Value::Real(r) => database::Value::Real(r),
                            dockpost_cache::Value::Text(t) => database::Value::Text(t),
                            dockpost_cache::Value::Blob(b) => database::Value::Blob(b),
                        })
                        .collect()
                })
                .collect(),
        })
    }
}

fn values(params: Vec<database::Value>) -> Vec<dockpost_cache::Value> {
    params
        .into_iter()
        .map(|value| match value {
            database::Value::Null => dockpost_cache::Value::Null,
            database::Value::Integer(i) => dockpost_cache::Value::Integer(i),
            database::Value::Real(r) => dockpost_cache::Value::Real(r),
            database::Value::Text(t) => dockpost_cache::Value::Text(t),
            database::Value::Blob(b) => dockpost_cache::Value::Blob(b),
        })
        .collect()
}

impl<T: Transport> WasiView for HostState<T> {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl<T: Transport> HostState<T> {
    async fn forward(
        &mut self,
        method: &Method,
        url: &Url,
        headers: &[(String, String)],
        body: Option<Body>,
        access: &Access,
    ) -> Result<crate::HttpResponse, http::Error> {
        let request = HttpRequest {
            method: method.clone(),
            url: url.clone(),
            authorization: (*access == Access::Account).then(|| self.credentials.authorization()),
            headers: headers.to_vec(),
            body,
        };
        let http = Arc::clone(&self.http);
        http.send(request)
            .await
            .map_err(|e| http::Error::Failed(e.to_string()))
    }

    /// Makes a request the add-on asked for, if it may reach `url`, and renews an expired
    /// token once.
    async fn request(
        &mut self,
        method: Method,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<Body>,
    ) -> Result<http::Response, http::Error> {
        let url =
            Url::parse(url).map_err(|_| http::Error::NotPermitted(format!("not a URL: {url}")))?;
        let access = self.grant.check(&url).map_err(http::Error::NotPermitted)?;
        if let Some((name, _)) = headers.iter().find(|(name, _)| core_header(name)) {
            return Err(http::Error::NotPermitted(format!(
                "the core sets the {name} header"
            )));
        }
        let renewable = access == Access::Account
            && matches!(self.credentials, Credentials::OAuth { .. })
            && !self.refreshed;
        let again = if renewable { body.clone() } else { None };
        let mut response = self.forward(&method, &url, &headers, body, &access).await?;
        if renewable && matches!(response.status, 401 | 403) {
            self.refreshed = true;
            self.credentials = credentials(&*self.http, &self.account, true)
                .await
                .map_err(|e| http::Error::Failed(e.to_string()))?;
            response = self
                .forward(&method, &url, &headers, again, &access)
                .await?;
        }
        if response.body.len() > MAX_RESPONSE {
            return Err(http::Error::NotPermitted(format!(
                "the response from {} is larger than {} MiB",
                url.host_str().unwrap_or_default(),
                MAX_RESPONSE >> 20
            )));
        }
        Ok(http::Response {
            status: response.status,
            headers: response.headers,
            body: response.body,
        })
    }
}

impl<T: Transport> http::Host for HostState<T> {
    async fn send(&mut self, request: http::Request) -> Result<http::Response, http::Error> {
        let method = match request.method {
            http::Method::Get => Method::Get,
            http::Method::Post => Method::Post,
            http::Method::Put => Method::Put,
            http::Method::Patch => Method::Patch,
            http::Method::Delete => Method::Delete,
            http::Method::Other(method) => Method::Other(method),
        };
        let body = request.body.map(Body::Json);
        self.request(method, &request.url, request.headers, body)
            .await
    }
}

/// Headers only the core sets: credentials, and those of the connection itself.
fn core_header(name: &str) -> bool {
    const CORE: [&str; 8] = [
        "authorization",
        "proxy-authorization",
        "cookie",
        "host",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
    ];
    CORE.iter().any(|core| name.eq_ignore_ascii_case(core))
}

impl store::Mailbox {
    pub(crate) fn into_model(self, account: &AccountId) -> Mailbox {
        Mailbox {
            account: account.clone(),
            remote_id: self.id,
            name: self.name,
            parent: self.parent,
            role: self.role.map(|role| match role {
                store::Role::Inbox => Role::Inbox,
                store::Role::Archive => Role::Archive,
                store::Role::Drafts => Role::Drafts,
                store::Role::Sent => Role::Sent,
                store::Role::Junk => Role::Junk,
                store::Role::Trash => Role::Trash,
            }),
            sort_order: self.sort_order,
            total: self.total,
            unread: self.unread,
        }
    }
}

impl store::Email {
    pub(crate) fn into_model(self, account: &AccountId) -> Result<Email, Error> {
        let addresses = |list: Vec<store::Address>| {
            list.into_iter()
                .map(|a| Address {
                    name: a.name,
                    email: a.email,
                })
                .collect()
        };
        Ok(Email {
            account: account.clone(),
            received_at: Timestamp::from_millisecond(self.received_at)
                .map_err(|_| Error::Provider(format!("email {} has an invalid date", self.id)))?,
            remote_id: self.id,
            thread: self.thread,
            mailboxes: self.mailboxes,
            flags: Flags {
                seen: self.flags.seen,
                flagged: self.flags.flagged,
                answered: self.flags.answered,
                draft: self.flags.draft,
            },
            from: addresses(self.from),
            to: addresses(self.to),
            subject: self.subject,
            preview: self.preview,
            size: self.size,
            has_attachment: self.has_attachment,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(hosts: &[&str]) -> Grant {
        Grant {
            origins: vec![
                Url::parse("https://mail.example.com/jmap/session")
                    .unwrap()
                    .origin(),
            ],
            domains: vec!["cloud.example".to_owned()],
            hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
        }
    }

    fn check(grant: &Grant, url: &str) -> Result<Access, String> {
        grant.check(&Url::parse(url).unwrap())
    }

    #[test]
    fn grants_the_account_origin_with_credentials_and_manifest_hosts_without() {
        let grant = grant(&["api.example.org"]);

        assert_eq!(
            check(&grant, "https://mail.example.com/jmap/"),
            Ok(Access::Account)
        );
        assert_eq!(
            check(&grant, "https://api.example.org/v1"),
            Ok(Access::Public)
        );
        assert_eq!(
            check(&grant, "https://p42-dav.cloud.example/42/"),
            Ok(Access::Account)
        );
    }

    #[test]
    fn refuses_every_other_url() {
        let grant = grant(&["api.example.org"]);

        for url in [
            "https://other.example.com/jmap/",
            "https://mail.example.com:8443/jmap/",
            "http://mail.example.com/jmap/",
            "http://api.example.org/v1",
            "https://sub.api.example.org/v1",
            "file:///etc/passwd",
            "http://dav.cloud.example/",
            "https://evilcloud.example/",
            "https://cloud.example.org/",
        ] {
            assert!(check(&grant, url).is_err(), "{url} was allowed");
        }
    }

    #[test]
    fn a_provider_without_mail_store_signs_in_but_serves_no_mail() {
        let component = Component::new(engine(), JMAP_COMPONENT).unwrap();
        let provides = |line: &&str| !line.starts_with("provides");
        let manifest: Vec<_> = JMAP_MANIFEST.lines().filter(provides).collect();
        let manifest = manifest.join("\n");

        let provider =
            Provider::<crate::ReqwestTransport>::load(&manifest, &component, Limits::PROVIDER)
                .unwrap();

        assert!(provider.mail.is_none());
    }
}
