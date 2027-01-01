//! Core services: accounts, their credentials in the OS keychain, and authenticated HTTP.
//!
//! The app sets the keychain backend with `keyring_core::set_default_store` at
//! startup. Credentials go only to the origin the user signed in to and to the
//! API URL its session names, and only over HTTPS (plain HTTP on loopback is
//! allowed for local development).

mod addons;
mod api;
mod autoconfig;
mod calendar;
mod connections;
mod contacts;
mod discovery;
mod error_info;
mod folders;
mod guests;
mod http;
mod ical;
mod invitations;
mod newsletters;
mod oauth;
mod outbox;
mod query;
pub mod render;
mod search;
mod secrets;
mod snooze;
mod sync;
mod tasks;
mod unsubscribe;

use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use dockpost_cache::Cache;
pub use dockpost_cache::Identity;
use dockpost_model::{Account, AccountId, Contract, Mailbox};
use url::{Host, Origin, Url};

pub use calendar::Reminder;
pub use connections::Socket;
pub use discovery::{AccountProvider, Service};
pub use error_info::ErrorInfo;
pub use http::{
    Body, HttpError, HttpRequest, HttpResponse, Method, ReqwestTransport, Transport, download,
};
pub use search::{SearchResults, ServerResults};
use secrets::Reach;
pub use secrets::{Credentials, Secret, cache_key};
pub use sync::{SyncReport, Synced};

const MAX_REDIRECTS: usize = 5;
/// The provider's version when it was last asked what an account offers.
const ASKED_VERSION: &str = "AskedVersion";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0:?} is not a valid server address")]
    InvalidServer(String),
    #[error("{0} is not encrypted; use an https:// address")]
    InsecureServer(String),
    #[error(
        "the server sent the sign-in to another address ({0}), probably a login page in front \
         of it; enter the mail server's own address instead"
    )]
    CrossOriginRedirect(String),
    #[error("the server rejected the sign-in")]
    Unauthorized,
    #[error("the server answered with HTTP status {0}")]
    HttpStatus(u16),
    #[error("this account offers nothing Dockpost can use")]
    NothingOffered,
    #[error("there is no provider {0}")]
    UnknownProvider(String),
    #[error("there is no account {0}")]
    UnknownAccount(String),
    #[error("the keychain has no credentials for this account; sign in again")]
    MissingCredentials,
    #[error("{0} offers no OAuth sign-in; use an app password or name an identity provider")]
    OAuthUnsupported(String),
    #[error("OAuth sign-in failed: {0}")]
    OAuth(String),
    #[error("network error: {0}")]
    Http(#[from] HttpError),
    /// Only the message: some keychain errors carry the stored secret in their fields.
    #[error("keychain error: {0}")]
    Keychain(String),
    #[error("cache error: {0}")]
    Cache(#[from] dockpost_cache::Error),
    #[error("unexpected server response: {0}")]
    Jmap(#[from] dockpost_jmap::Error),
    #[error("the server is unreachable: {0}")]
    Unreachable(String),
    #[error("{0}")]
    NotPermitted(String),
    /// The provider add-on reported a failure.
    #[error("{0}")]
    Provider(String),
    #[error("there is no core function {0}")]
    UnknownMethod(String),
    #[error("invalid parameters for {0}")]
    InvalidParams(String),
    /// An add-on could not be loaded or crashed.
    #[error("add-on error: {0}")]
    Addon(String),
    #[error("accounts still use {0}; remove them first")]
    AddonInUse(String),
    #[error("this account's provider cannot send files")]
    FilesUnsupported,
    #[error("this account's provider cannot do this")]
    Unsupported,
    #[error("a message holds at most {0} MB of files")]
    FilesTooLarge(u64),
}

impl From<keyring_core::Error> for Error {
    fn from(error: keyring_core::Error) -> Self {
        Self::Keychain(error.to_string())
    }
}

/// Where to sign in with OAuth. By default the mail server's own authorization
/// server, with a client registered on the fly; an identity provider in front of
/// the server (such as the one its accounts come from) needs its issuer URL and
/// a client ID registered there for Dockpost.
#[derive(Debug, Clone, Default)]
pub struct OAuthProvider {
    pub issuer: Option<String>,
    pub client_id: Option<String>,
    /// The address the user entered, so the sign-in page offers that account rather
    /// than one the browser is already signed in to.
    pub login_hint: Option<String>,
}

pub struct Core<T: Transport> {
    cache: Mutex<Cache>,
    http: Arc<T>,
    /// The installed provider add-ons.
    providers: RwLock<Vec<Arc<addons::Provider<T>>>>,
    /// Where provider databases live, and their key; without it they live in memory.
    addon_data: Option<(PathBuf, [u8; 32])>,
    /// Where saved attachments go; without it they cannot be saved.
    downloads: Option<PathBuf>,
    /// Where copies of attachments go to be opened; without it they can only be saved.
    opened: Option<PathBuf>,
    /// Rendered messages, newest last.
    pages: Mutex<VecDeque<api::Page>>,
    /// One outbox replay at a time, so nothing is sent or changed twice.
    flushing: tokio::sync::Mutex<()>,
    /// Wakes [`Core::next_due`] when a message is held back.
    held: tokio::sync::Notify,
    /// Held while the servers are asked about newsletters.
    asking: tokio::sync::Mutex<()>,
}

impl<T: Transport> Core<T> {
    /// A core without providers: they come from installed packages (`install_provider`).
    pub fn new(cache: Cache, http: T) -> Self {
        Self {
            cache: Mutex::new(cache),
            http: Arc::new(http),
            providers: RwLock::default(),
            addon_data: None,
            downloads: None,
            opened: None,
            pages: Mutex::default(),
            flushing: tokio::sync::Mutex::default(),
            held: tokio::sync::Notify::default(),
            asking: tokio::sync::Mutex::default(),
        }
    }

    /// Adds the JMAP and Graph providers as `npm run build` fetched them, for development
    /// builds and tests; an installed package of the same ID replaces one.
    #[cfg(debug_assertions)]
    pub fn with_dev_providers(self) -> Result<Self, Error> {
        self.providers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .extend([
                Arc::new(addons::Provider::jmap()?),
                Arc::new(addons::Provider::graph()?),
            ]);
        Ok(self)
    }

    /// Keeps each provider's own database in `dir`, encrypted with `key`; without this
    /// they live in memory.
    pub fn with_addon_data(mut self, dir: &std::path::Path, key: [u8; 32]) -> Self {
        let providers = self
            .providers
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for provider in providers {
            let provider = Arc::get_mut(provider).expect("no provider is shared before start");
            provider.keep_data_in(dir.join(format!("{}.db", provider.id)), key);
        }
        self.addon_data = Some((dir.to_owned(), key));
        self
    }

    /// Saves attachments into `dir`, such as the user's downloads folder.
    pub fn with_downloads(mut self, dir: PathBuf) -> Self {
        self.downloads = Some(dir);
        self
    }

    /// Puts copies of attachments the user opens into `dir`, and removes those of the last run.
    pub fn with_opened(mut self, dir: PathBuf) -> Self {
        // One still open elsewhere may refuse; the next start tries again.
        let _ = std::fs::remove_dir_all(&dir);
        self.opened = Some(dir);
        self
    }

    /// Loads a provider add-on from its package, replacing an installed one of the same ID.
    pub fn install_provider(&self, package: &dockpost_addon::Package) -> Result<(), Error> {
        let id = package.manifest.id.as_str();
        let mut provider = addons::Provider::from_package(package)?;
        if let Some((dir, key)) = &self.addon_data {
            provider.keep_data_in(dir.join(format!("{id}.db")), *key);
        }
        let mut providers = self
            .providers
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        providers.retain(|p| p.id != id);
        providers.push(Arc::new(provider));
        Ok(())
    }

    /// Forgets an installed add-on: its provider, while no account uses it, its database
    /// and the settings it kept.
    pub fn uninstall_addon(&self, id: &str) -> Result<(), Error> {
        if self.accounts()?.iter().any(|a| a.provider == id) {
            return Err(Error::AddonInUse(id.to_owned()));
        }
        {
            let mut providers = self
                .providers
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            providers.retain(|p| p.id != id);
        }
        if let Some((dir, _)) = &self.addon_data {
            match std::fs::remove_file(dir.join(format!("{id}.db"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Error::Addon(format!("cannot delete its database: {e}")));
                }
                _ => {}
            }
        }
        self.cache().remove_addon_values(id)?;
        Ok(())
    }

    /// Every installed provider, as of now.
    fn providers(&self) -> Vec<Arc<addons::Provider<T>>> {
        self.providers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Signs in with a username and an (app) password to `server`, a host name or URL,
    /// which the add-on `provider` serves.
    pub async fn add_account(
        &self,
        provider: &str,
        server: &str,
        username: &str,
        password: Secret,
    ) -> Result<Account, Error> {
        let credentials = Credentials::Basic {
            username: username.trim().to_owned(),
            password,
            servers: Vec::new(),
            address: String::new(),
        };
        self.sign_in(provider, server_url(server)?, credentials)
            .await
    }

    /// Signs in with one username and password to several servers: each a service, `imap`,
    /// `smtp`, `caldav` or `carddav`, and its URL, such as `imaps://imap.example.com`. The
    /// first one names the account. None of them tells the account's mail `address`, so the
    /// user does.
    pub async fn add_account_with_servers(
        &self,
        provider: &str,
        servers: &[(&str, &str)],
        address: &str,
        username: &str,
        password: Secret,
    ) -> Result<Account, Error> {
        let servers = servers
            .iter()
            .map(|(service, url)| {
                let url = match *service {
                    "caldav" | "carddav" => server_url(url)?,
                    _ => connections::url(service, url)?,
                };
                Ok(((*service).to_owned(), url))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let (_, signed_at) = servers
            .first()
            .cloned()
            .ok_or_else(|| Error::InvalidServer(String::new()))?;
        let credentials = Credentials::Basic {
            username: username.trim().to_owned(),
            password,
            servers,
            address: address.trim().to_owned(),
        };
        self.sign_in(provider, signed_at, credentials).await
    }

    /// Signs in to `server`, which the add-on `provider` serves, with OAuth in the system
    /// browser; `open` shows the authorization URL there. The browser returns to a loopback
    /// address on this device.
    pub async fn add_account_with_oauth(
        &self,
        provider: &str,
        server: &str,
        oauth: &OAuthProvider,
        open: impl FnOnce(&Url) -> Result<(), String>,
    ) -> Result<Account, Error> {
        let signed_at = server_url(server)?;
        let loopback = oauth::Loopback::bind().await?;
        let entry = self.provider(provider)?;
        let fixed = entry.account.as_ref().and_then(|a| a.oauth.as_ref());
        let (metadata, client_id) = match fixed {
            Some(entry) => (oauth::Metadata::fixed(entry)?, entry.client_id.clone()),
            None => {
                self.identity_provider(server, &signed_at, oauth, &loopback)
                    .await?
            }
        };

        let pkce = oauth::pkce()?;
        let state = oauth::random_token()?;
        let authorization = oauth::AuthorizationRequest {
            metadata: &metadata,
            client_id: &client_id,
            redirect_uri: &loopback.redirect_uri,
            state: &state,
            challenge: &pkce.challenge,
            login_hint: oauth.login_hint.as_deref().map(str::trim),
        };
        open(&authorization.url()).map_err(Error::OAuth)?;
        let redirect_uri = loopback.redirect_uri.clone();
        let mut connections = Vec::new();
        for (service, entry) in fixed.iter().flat_map(|o| &o.connections) {
            connections.push(Reach {
                service: service.clone(),
                server: connections::url(service, &entry.server)?,
                scope: entry.scopes.join(" "),
            });
        }
        // One token is good for one service: this one for the account's own server.
        let scope = fixed.filter(|_| !connections.is_empty());
        let scope = scope.map(|o| o.scopes.join(" "));
        let code = loopback.code(&state).await?;
        let tokens = oauth::exchange_code(
            &*self.http,
            &metadata.token_endpoint,
            &client_id,
            &code,
            &pkce.verifier,
            &redirect_uri,
            scope.as_deref(),
        )
        .await?;

        let credentials = Credentials::OAuth {
            client_id,
            token_endpoint: metadata.token_endpoint.to_string(),
            revocation_endpoint: metadata.revocation_endpoint.map(|u| u.to_string()),
            expires_at: tokens.expires_at(),
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            scope,
            connections,
            address: String::new(),
        };
        self.sign_in(provider, signed_at, credentials).await
    }

    /// The identity provider the user named, or the server's own, and a client ID there:
    /// the one given, or one registered for Dockpost.
    async fn identity_provider(
        &self,
        server: &str,
        signed_at: &Url,
        oauth: &OAuthProvider,
        loopback: &oauth::Loopback,
    ) -> Result<(oauth::Metadata, String), Error> {
        let issuer = match oauth.issuer.as_deref().map(str::trim) {
            Some(issuer) if !issuer.is_empty() => {
                let url =
                    Url::parse(issuer).map_err(|_| Error::InvalidServer(issuer.to_owned()))?;
                ensure_secure(&url)?;
                url
            }
            _ => Url::parse(&signed_at.origin().ascii_serialization())
                .map_err(|_| Error::InvalidServer(server.to_owned()))?,
        };
        let metadata = oauth::discover(&*self.http, &issuer).await?;
        let client_id = match oauth.client_id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id.to_owned(),
            _ => match &metadata.registration_endpoint {
                Some(endpoint) => {
                    oauth::register(&*self.http, endpoint, &loopback.redirect_uri).await?
                }
                None => return Err(Error::OAuthUnsupported(issuer.to_string())),
            },
        };
        Ok((metadata, client_id))
    }

    /// Lets the provider check fresh credentials, then stores the account. Signing in
    /// again to the same account keeps its ID.
    async fn sign_in(
        &self,
        provider: &str,
        signed_at: Url,
        mut credentials: Credentials,
    ) -> Result<Account, Error> {
        let provider = self.provider(provider)?;
        let signed = provider
            .sign_in(self.http.clone(), &signed_at, credentials.clone())
            .await?;
        if let Credentials::OAuth { address, .. } = &mut credentials {
            address.clone_from(&signed.name);
        }
        let server =
            Url::parse(&signed.server).map_err(|_| Error::InvalidServer(signed.server.clone()))?;
        let origin = origin(&server);
        if origin != self::origin(&signed_at) {
            return Err(Error::CrossOriginRedirect(signed.server));
        }
        if signed.contracts.is_empty() {
            return Err(Error::NothingOffered);
        }
        let same = |a: &Account| {
            a.provider == provider.id
                && a.remote_id == signed.remote_id
                && Url::parse(&a.server).is_ok_and(|s| self::origin(&s) == origin)
        };
        let id = match self.accounts()?.into_iter().find(same) {
            Some(existing) => existing.id,
            None => AccountId(format!("{}:{}:{}", provider.id, origin, signed.remote_id)),
        };
        let account = Account {
            id,
            provider: provider.id.clone(),
            remote_id: signed.remote_id,
            name: signed.name,
            server: server.to_string(),
            contracts: signed
                .contracts
                .into_iter()
                .map(|name| Contract {
                    name,
                    enabled: true,
                })
                .collect(),
        };

        secrets::store(&account.id, &credentials)?;
        if let Err(error) = self.cache().upsert_account(&account) {
            let _ = secrets::delete(&account.id);
            return Err(error.into());
        }
        let version = &provider.version;
        self.cache()
            .set_sync_state(&account.id, ASKED_VERSION, version)?;
        Ok(account)
    }

    /// Once after an update of the account's provider: asks it again what the account offers,
    /// with DAV servers it could not use before. Whether there is something new.
    pub async fn look_for_more(&self, id: &AccountId) -> Result<bool, Error> {
        let mut account = self.account(id)?;
        let provider = self.provider(&account.provider)?;
        let asked = self.cache().sync_state(id, ASKED_VERSION)?;
        if asked.as_ref() == Some(&provider.version) {
            return Ok(false);
        }
        let found = self.ask_again(&mut account, &provider).await;
        if !found.as_ref().is_err_and(Error::is_temporary) {
            self.cache()
                .set_sync_state(id, ASKED_VERSION, &provider.version)?;
        }
        found
    }

    async fn ask_again(
        &self,
        account: &mut Account,
        provider: &addons::Provider<T>,
    ) -> Result<bool, Error> {
        // Its token is for what the user agreed to: only a new sign-in can bring more.
        if provider.account.as_ref().is_some_and(|a| a.oauth.is_some()) {
            return Ok(false);
        }
        let url = Url::parse(&account.server)
            .map_err(|_| Error::InvalidServer(account.server.clone()))?;
        let mut credentials = credentials(&*self.http, &account.id, false).await?;
        let mut more = false;
        if let Credentials::Basic {
            servers, address, ..
        } = &mut credentials
            && provider.speaks_mail()
            && !servers.iter().any(|(s, _)| s.ends_with("dav"))
            && let Some((_, domain)) = address.rsplit_once('@')
        {
            let found = Box::pin(self.dav_for(domain, url.host_str())).await;
            servers.extend(found.services().inspect(|_| more = true));
        }
        let signed = provider
            .sign_in(self.http.clone(), &url, credentials.clone())
            .await?;
        let known = |name: &String| account.contracts.iter().any(|c| c.name == *name);
        let new: Vec<_> = signed.contracts.into_iter().filter(|n| !known(n)).collect();
        if new.is_empty() {
            return Ok(false);
        }
        if more {
            secrets::store(&account.id, &credentials)?;
        }
        let enabled = |name| Contract {
            name,
            enabled: true,
        };
        account.contracts.extend(new.into_iter().map(enabled));
        self.cache().upsert_account(account)?;
        Ok(true)
    }

    /// What the account's provider can serve once the user signs in again: its identity
    /// provider asks for more than it did when they signed in.
    pub fn needs_sign_in_for(&self, account: &Account) -> Vec<String> {
        let Ok(provider) = self.provider(&account.provider) else {
            return Vec::new();
        };
        if provider.account.as_ref().is_none_or(|a| a.oauth.is_none()) {
            return Vec::new();
        }
        let missing = |name: &&String| account.contracts.iter().all(|c| c.name != **name);
        provider.provides.iter().filter(missing).cloned().collect()
    }

    /// Whether new mail would come sooner once the user signs in again: the provider can listen at a
    /// server they have not agreed to yet (ADR 29).
    pub fn hears_after_sign_in(&self, account: &Account) -> bool {
        let Ok(provider) = self.provider(&account.provider) else {
            return false;
        };
        let oauth = provider.account.as_ref().and_then(|a| a.oauth.as_ref());
        let Some(wanted) = oauth.filter(|o| !o.connections.is_empty()) else {
            return false;
        };
        let Ok(Credentials::OAuth { connections, .. }) = secrets::load(&account.id) else {
            return false;
        };
        let agreed = |service: &String| connections.iter().any(|c| c.service == *service);
        account.uses("mail.store") && !wanted.connections.keys().all(agreed)
    }

    /// Switches one of the contracts an account offers on or off.
    pub fn set_contract(&self, id: &AccountId, contract: &str, enabled: bool) -> Result<(), Error> {
        let account = self.account(id)?;
        if self.cache().set_contract(&account.id, contract, enabled)? {
            Ok(())
        } else {
            Err(Error::InvalidParams(format!("{contract} for {}", id.0)))
        }
    }

    /// The name and signature the user set for an account.
    pub fn identity(&self, id: &AccountId) -> Result<Identity, Error> {
        Ok(self.cache().identity(id)?)
    }

    pub fn set_identity(&self, id: &AccountId, identity: &Identity) -> Result<(), Error> {
        let account = self.account(id)?;
        // A line break in the name would end the header it is written to.
        let clean = |c: char| if c.is_control() { ' ' } else { c };
        let identity = Identity {
            name: identity.name.trim().chars().map(clean).collect(),
            signature: identity.signature.trim_end().to_owned(),
        };
        Ok(self.cache().set_identity(&account.id, &identity)?)
    }

    pub fn accounts(&self) -> Result<Vec<Account>, Error> {
        Ok(self.cache().accounts()?)
    }

    /// Revokes OAuth tokens where the server supports it, removes the credentials from
    /// the keychain, then everything cached for the account.
    pub async fn remove_account(&self, id: &AccountId) -> Result<(), Error> {
        if let Ok(Credentials::OAuth {
            client_id,
            revocation_endpoint: Some(endpoint),
            access_token,
            refresh_token,
            ..
        }) = secrets::load(id)
            && let Ok(endpoint) = Url::parse(&endpoint)
        {
            let token = refresh_token.unwrap_or(access_token);
            oauth::revoke(&*self.http, &endpoint, &client_id, &token).await;
        }
        secrets::delete(id)?;
        self.cache().remove_account(id)?;
        Ok(())
    }

    /// The cached mailboxes of an account, as of its last sync.
    pub fn mailboxes(&self, id: &AccountId) -> Result<Vec<Mailbox>, Error> {
        Ok(self.cache().mailboxes(id)?)
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn provider(&self, id: &str) -> Result<Arc<addons::Provider<T>>, Error> {
        self.providers()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| Error::UnknownProvider(id.to_owned()))
    }

    #[cfg(test)]
    fn install(&mut self, provider: addons::Provider<T>) {
        self.providers.get_mut().unwrap().push(Arc::new(provider));
    }

    fn account(&self, id: &AccountId) -> Result<Account, Error> {
        self.accounts()?
            .into_iter()
            .find(|a| &a.id == id)
            .ok_or_else(|| Error::UnknownAccount(id.0.clone()))
    }
}

/// The stored credentials, refreshed first when they are about to expire or `force` is set.
async fn credentials<T: Transport>(
    http: &T,
    id: &AccountId,
    force: bool,
) -> Result<Credentials, Error> {
    let credentials = secrets::load(id)?;
    if !(force || credentials.expiring(oauth::now())) {
        return Ok(credentials);
    }
    let Credentials::OAuth {
        client_id,
        token_endpoint,
        revocation_endpoint,
        refresh_token: Some(refresh_token),
        scope,
        connections,
        address,
        ..
    } = credentials
    else {
        return Ok(credentials);
    };
    let endpoint =
        Url::parse(&token_endpoint).map_err(|_| Error::InvalidServer(token_endpoint.clone()))?;
    let scoped = scope.as_deref();
    let tokens = oauth::refresh(http, &endpoint, &client_id, &refresh_token, scoped).await?;
    let refreshed = Credentials::OAuth {
        client_id,
        token_endpoint,
        revocation_endpoint,
        expires_at: tokens.expires_at(),
        access_token: tokens.access_token,
        // Servers that rotate refresh tokens send a new one; others keep the old one valid.
        refresh_token: Some(tokens.refresh_token.unwrap_or(refresh_token)),
        scope,
        connections,
        address,
    };
    secrets::store(id, &refreshed)?;
    Ok(refreshed)
}

/// A token for the account's server for `service` besides its own, and that server. `None` if the
/// user has not agreed to it.
async fn token_for<T: Transport>(
    http: &T,
    id: &AccountId,
    service: &str,
) -> Result<Option<(Url, Secret)>, Error> {
    let Credentials::OAuth {
        client_id,
        token_endpoint,
        refresh_token: Some(refresh_token),
        connections,
        ..
    } = secrets::load(id)?
    else {
        return Ok(None);
    };
    let Some(reach) = connections.into_iter().find(|c| c.service == service) else {
        return Ok(None);
    };
    let endpoint =
        Url::parse(&token_endpoint).map_err(|_| Error::InvalidServer(token_endpoint.clone()))?;
    let scope = Some(reach.scope.as_str());
    let tokens = oauth::refresh(http, &endpoint, &client_id, &refresh_token, scope).await?;
    // Loaded anew: the account's own token may have been renewed meanwhile.
    if let Some(new) = tokens.refresh_token
        && let Ok(mut now) = secrets::load(id)
        && let Credentials::OAuth { refresh_token, .. } = &mut now
    {
        *refresh_token = Some(new);
        secrets::store(id, &now)?;
    }
    Ok(Some((reach.server, tokens.access_token)))
}

/// A server the user typed: a host name or a URL, HTTPS unless on loopback.
fn server_url(server: &str) -> Result<Url, Error> {
    let server = server.trim();
    let invalid = || Error::InvalidServer(server.to_owned());
    let url = if server.contains("://") {
        Url::parse(server)
    } else {
        Url::parse(&format!("https://{server}"))
    }
    .map_err(|_| invalid())?;
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    ensure_secure(&url)?;
    Ok(url)
}

/// Scheme, host and port. The URL standard gives schemes such as `imaps` no origin.
fn origin(url: &Url) -> String {
    match url.origin() {
        Origin::Tuple(..) => url.origin().ascii_serialization(),
        Origin::Opaque(_) => {
            let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
            format!(
                "{}://{}{port}",
                url.scheme(),
                url.host_str().unwrap_or_default()
            )
        }
    }
}

/// Whether the URL leads to this device. Outside the web's schemes an address is a domain too.
fn on_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            domain == "localhost" || domain.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn ensure_secure(url: &Url) -> Result<(), Error> {
    let loopback = on_loopback(url);
    match url.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        _ => Err(Error::InsecureServer(url.to_string())),
    }
}

#[cfg(test)]
mod tests;
