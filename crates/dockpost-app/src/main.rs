#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod addons;
mod desktop;
mod messages;
#[cfg(target_os = "linux")]
mod panel;
mod updates;
mod windows;

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Mutex, MutexGuard, PoisonError};

use dockpost_cache::Cache;
use dockpost_core::{
    AccountProvider, Core, ErrorInfo, Identity, OAuthProvider, ReqwestTransport, SearchResults,
    Secret, ServerResults, Service, Synced, render,
};
use dockpost_model::{Account, AccountId, Mailbox};
use serde::Serialize;
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type AppCore = Core<ReqwestTransport>;

/// One background sync per account, and each window's channel for their news.
#[derive(Default)]
struct Watchers {
    tasks: Mutex<HashMap<AccountId, JoinHandle<()>>>,
    channels: windows::Listeners<SyncEvent>,
}

impl Watchers {
    fn tasks(&self) -> MutexGuard<'_, HashMap<AccountId, JoinHandle<()>>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stop(&self, id: &AccountId) {
        if let Some(task) = self.tasks().remove(id) {
            task.abort();
        }
    }

    fn notify(&self, event: SyncEvent) {
        self.channels.send_all(&event);
    }

    /// Has the views read again what they show of an account: one part, or all of it.
    fn changed(&self, account: &AccountId, part: Option<Synced>) {
        self.notify(SyncEvent {
            account: account.0.clone(),
            part,
            error: None,
        });
    }
}

/// Tells the window that an account synced (`error` empty) or failed to.
#[derive(Clone, Serialize)]
struct SyncEvent {
    account: String,
    /// What was synced; empty if it concerns all of the account, such as an error or its removal.
    part: Option<Synced>,
    error: Option<ErrorInfo>,
}

/// Syncs the account in the background while the user uses any of what it offers.
fn watch_account(app: &AppHandle, account: &Account) {
    if account.contracts.iter().any(|c| c.enabled) {
        watch(app, account.id.clone());
    } else {
        app.state::<Watchers>().stop(&account.id);
    }
    // What the user turned off goes from the views at once.
    app.state::<Watchers>().changed(&account.id, None);
}

fn watch(app: &AppHandle, id: AccountId) {
    let handle = app.clone();
    let account = id.clone();
    let task = tauri::async_runtime::spawn(async move {
        let watchers = handle.state::<Watchers>();
        let mut notify = |result: Result<_, &dockpost_core::Error>| {
            if let Ok(Synced::Mail | Synced::Progress) = result {
                desktop::tell_of_mail(&handle, &account);
            }
            watchers.notify(SyncEvent {
                account: account.0.clone(),
                part: result.as_ref().ok().copied(),
                error: result.err().map(ErrorInfo::from),
            });
        };
        let core = handle.state::<AppCore>();
        if let Ok(true) = core.look_for_more(&account).await {
            watchers.changed(&account, None);
        }
        core.watch(&account, &mut notify).await;
    });
    if let Some(old) = app.state::<Watchers>().tasks().insert(id, task) {
        old.abort();
    }
}

#[derive(Serialize)]
struct CoreInfo {
    name: &'static str,
    version: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountView {
    id: String,
    name: String,
    server: String,
    /// The contracts it offers, such as `mail.store`, and whether each is used.
    contracts: Vec<ContractView>,
    /// The contracts it could offer after signing in again.
    sign_in_for: Vec<String>,
    /// Whether new mail would come sooner after signing in again.
    sooner_after_sign_in: bool,
}

#[derive(Serialize)]
struct ContractView {
    name: String,
    enabled: bool,
}

impl AccountView {
    fn of(core: &AppCore, account: Account) -> Self {
        Self {
            sign_in_for: core.needs_sign_in_for(&account),
            sooner_after_sign_in: core.hears_after_sign_in(&account),
            id: account.id.0,
            name: account.name,
            server: account.server,
            contracts: account
                .contracts
                .into_iter()
                .map(|c| ContractView {
                    name: c.name,
                    enabled: c.enabled,
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct MailboxView {
    name: String,
    role: Option<String>,
    total: u64,
    unread: u64,
}

impl From<Mailbox> for MailboxView {
    fn from(mailbox: Mailbox) -> Self {
        Self {
            name: mailbox.name,
            role: mailbox.role.map(|r| format!("{r:?}").to_lowercase()),
            total: mailbox.total,
            unread: mailbox.unread,
        }
    }
}

#[tauri::command]
fn core_info() -> CoreInfo {
    CoreInfo {
        name: "Dockpost",
        version: env!("CARGO_PKG_VERSION"),
    }
}

#[tauri::command]
fn list_accounts(core: State<'_, AppCore>) -> Result<Vec<AccountView>, ErrorInfo> {
    let accounts = core.accounts()?.into_iter();
    Ok(accounts.map(|a| AccountView::of(&core, a)).collect())
}

/// The installed providers accounts can be set up with.
#[tauri::command]
fn account_providers(core: State<'_, AppCore>) -> Vec<AccountProvider> {
    core.account_providers()
}

/// The servers the installed providers find for an email address or a server address.
#[tauri::command]
async fn discover_account(
    core: State<'_, AppCore>,
    address: String,
) -> Result<Vec<Service>, ErrorInfo> {
    Ok(core.discover(&address).await?)
}

/// The same for the servers the user names; `smtp` and `dav` may be empty.
#[tauri::command]
async fn discover_servers(
    core: State<'_, AppCore>,
    server: String,
    smtp: String,
    dav: String,
) -> Result<Vec<Service>, ErrorInfo> {
    Ok(core.discover_servers(&server, &smtp, &dav).await?)
}

#[tauri::command]
#[expect(clippy::too_many_arguments, reason = "the form's fields, by name")]
async fn add_account(
    app: AppHandle,
    core: State<'_, AppCore>,
    provider: String,
    server: String,
    smtp: Option<String>,
    caldav: Option<String>,
    carddav: Option<String>,
    address: String,
    username: String,
    password: String,
) -> Result<AccountView, ErrorInfo> {
    let password = Secret::new(password);
    // Without a server for sending, `server` is the one for calendars and contacts.
    let mail = smtp
        .as_deref()
        .map(|smtp| [("imap", &*server), ("smtp", smtp)]);
    let dav = [
        ("caldav", caldav.as_deref()),
        ("carddav", carddav.as_deref()),
    ];
    let dav = dav.into_iter().filter_map(|(name, url)| Some((name, url?)));
    let servers: Vec<_> = mail.into_iter().flatten().chain(dav).collect();
    let account = if servers.is_empty() {
        core.add_account(&provider, &server, &username, password)
            .await?
    } else {
        core.add_account_with_servers(&provider, &servers, &address, &username, password)
            .await?
    };
    watch_account(&app, &account);
    Ok(AccountView::of(&core, account))
}

/// Wakes a browser sign-in the user gave up.
#[derive(Default)]
struct GiveUp(tokio::sync::Notify);

#[tauri::command]
fn cancel_sign_in(give_up: State<'_, GiveUp>) {
    give_up.0.notify_waiters();
}

/// Opens the sign-in page in the system browser; the web view never sees it.
#[tauri::command]
async fn add_account_oauth(
    app: AppHandle,
    core: State<'_, AppCore>,
    provider: String,
    server: String,
    issuer: Option<String>,
    client_id: Option<String>,
    login_hint: Option<String>,
) -> Result<AccountView, ErrorInfo> {
    let oauth = OAuthProvider {
        issuer,
        client_id,
        login_hint,
    };
    let open = |url: &tauri::Url| {
        app.opener()
            .open_url(url.as_str(), None::<&str>)
            .map_err(|e| format!("cannot open the browser: {e}"))
    };
    let give_up = app.state::<GiveUp>();
    let account = tokio::select! {
        account = core.add_account_with_oauth(&provider, &server, &oauth, open) => account?,
        () = give_up.0.notified() => {
            return Err(ErrorInfo::new("cancelled", "the sign-in was cancelled".to_owned(), &[]));
        }
    };
    watch_account(&app, &account);
    Ok(AccountView::of(&core, account))
}

/// The name and signature on an account's messages.
#[derive(Serialize, serde::Deserialize)]
struct IdentityView {
    name: String,
    signature: String,
}

#[tauri::command]
fn account_identity(core: State<'_, AppCore>, id: String) -> Result<IdentityView, ErrorInfo> {
    let Identity { name, signature } = core.identity(&AccountId(id))?;
    Ok(IdentityView { name, signature })
}

#[tauri::command]
fn set_account_identity(
    core: State<'_, AppCore>,
    id: String,
    identity: IdentityView,
) -> Result<(), ErrorInfo> {
    let IdentityView { name, signature } = identity;
    Ok(core.set_identity(&AccountId(id), &Identity { name, signature })?)
}

/// Switches one of an account's contracts on or off; syncing follows mail and calendars.
#[tauri::command]
fn set_contract(
    app: AppHandle,
    core: State<'_, AppCore>,
    id: String,
    contract: String,
    enabled: bool,
) -> Result<(), ErrorInfo> {
    let id = AccountId(id);
    core.set_contract(&id, &contract, enabled)?;
    if let Some(account) = core.accounts()?.into_iter().find(|a| a.id == id) {
        watch_account(&app, &account);
    }
    Ok(())
}

#[tauri::command]
async fn remove_account(
    core: State<'_, AppCore>,
    watchers: State<'_, Watchers>,
    id: String,
) -> Result<(), ErrorInfo> {
    let id = AccountId(id);
    watchers.stop(&id);
    core.remove_account(&id).await?;
    watchers.changed(&id, None);
    Ok(())
}

/// The cached mailboxes; the account's watcher keeps them current.
#[tauri::command]
fn list_mailboxes(core: State<'_, AppCore>, id: String) -> Result<Vec<MailboxView>, ErrorInfo> {
    let mailboxes = core.mailboxes(&AccountId(id))?;
    Ok(mailboxes.into_iter().map(MailboxView::from).collect())
}

#[tauri::command]
fn list_addon_views(addons: State<'_, addons::Addons>) -> Vec<addons::AddonView> {
    addons.views()
}

/// A core function called by an add-on view; the core checks the add-on's permissions.
#[tauri::command]
async fn addon_call(
    app: AppHandle,
    window: tauri::WebviewWindow,
    core: State<'_, AppCore>,
    addons: State<'_, addons::Addons>,
    addon: String,
    method: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, ErrorInfo> {
    let manifest = addons.manifest(&addon).ok_or_else(|| {
        ErrorInfo::new(
            "unknown-addon",
            format!("there is no add-on {addon}"),
            &[("addon", &addon)],
        )
    })?;
    if method == "mail.attach" && (params["from"] == "dialog" || params["from"] == "drop") {
        // The first call checks that the view may attach to this draft, the second lists its files.
        core.addon_call(&manifest, &method, params.clone()).await?;
        let paths = if params["from"] == "drop" {
            app.state::<windows::Drops>().take(window.label())
        } else {
            pick_files(window).await
        };
        let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
        core.attach_files(&AccountId(text("account")), &text("draft"), &paths)
            .await?;
        return Ok(core.addon_call(&manifest, &method, params).await?);
    }
    let account = AccountId(params["account"].as_str().unwrap_or_default().to_owned());
    let title = params["title"].as_str().unwrap_or_default().to_owned();
    let result = core.addon_call(&manifest, &method, params).await?;
    if method == "mail.sync" {
        // A fresh watcher syncs at once, without the retry delay, and tells every window.
        let ids: Vec<String> = serde_json::from_value(result).unwrap_or_default();
        for id in ids {
            watch(&app, AccountId(id));
        }
        return Ok(serde_json::Value::Null);
    }
    if matches!(
        method.as_str(),
        "mail.createFolder" | "mail.updateFolder" | "mail.removeFolder"
    ) {
        // The server may have changed more than the cache was told, such as a moved folder's ID.
        watch(&app, account.clone());
    }
    // Other views may show the same: a task made here is due there.
    let part = match method.as_str() {
        "calendar.create" | "calendar.update" | "calendar.remove" => Some(Synced::Calendar),
        "tasks.create" | "tasks.update" | "tasks.remove" => Some(Synced::Tasks),
        "contacts.create" | "contacts.update" | "contacts.remove" => Some(Synced::Contacts),
        _ => None,
    };
    if part.is_some() {
        app.state::<Watchers>().changed(&account, part);
    }
    if method == "mail.newsletters" && result["complete"] == false {
        look_for_newsletters(app);
        return Ok(result);
    }
    if method == "mail.print" {
        windows::print(&app, &title, result["url"].as_str().unwrap_or_default())?;
        return Ok(serde_json::Value::Null);
    }
    if let ("mail.unsubscribe", Some(page)) = (method.as_str(), result["open"].as_str()) {
        open_link(app, page.to_owned())?;
        return Ok(serde_json::json!({}));
    }
    if method == "mail.openAttachment" {
        let path = result["path"].as_str().unwrap_or_default();
        app.opener().open_path(path, None::<&str>).map_err(|e| {
            let detail = e.to_string();
            ErrorInfo::new(
                "open-failed",
                format!("cannot open the file: {detail}"),
                &[("detail", &detail)],
            )
        })?;
        return Ok(serde_json::Value::Null);
    }
    if matches!(method.as_str(), "mail.saveAttachment" | "mail.saveMessage") {
        // The view learns the file's name, not where it is; the file manager shows it.
        let path = std::path::PathBuf::from(result["path"].as_str().unwrap_or_default());
        let _ = app.opener().reveal_item_in_dir(&path);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        return Ok(serde_json::json!({ "name": name }));
    }
    Ok(result)
}

/// Completes the list of newsletters in the background; the views hear of every step.
fn look_for_newsletters(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let watchers = app.state::<Watchers>();
        let mut on_found = |account: &AccountId, result: Result<(), &dockpost_core::Error>| {
            watchers.notify(SyncEvent {
                account: account.0.clone(),
                part: Some(Synced::Newsletters),
                error: result.err().map(ErrorInfo::from),
            });
        };
        let core = app.state::<AppCore>();
        if let Err(e) = core.look_for_newsletters(&mut on_found).await {
            eprintln!("cannot look for newsletters: {e}");
        }
    });
}

/// Lets the user choose files in the system's dialog; none if they cancel.
async fn pick_files(window: tauri::WebviewWindow) -> Vec<std::path::PathBuf> {
    // The end-to-end tests cannot reach a system dialog; a release never reads this.
    #[cfg(debug_assertions)]
    if let Some(paths) = std::env::var_os("DOCKPOST_PICK_FILES") {
        return std::env::split_paths(&paths).collect();
    }
    let dialog = window.dialog().file().set_parent(&window);
    tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_files())
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|file| file.into_path().ok())
        .collect()
}

/// A package file's bytes, sent as the raw request body.
fn package_bytes(request: &tauri::ipc::Request<'_>) -> Result<Vec<u8>, ErrorInfo> {
    match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => Ok(bytes.clone()),
        _ => Err(ErrorInfo::new(
            "invalid-params",
            "send the package as raw bytes",
            &[("method", "install_addon")],
        )),
    }
}

/// What a package asks for, before the user agrees to install it.
#[tauri::command]
fn inspect_addon(
    addons: State<'_, addons::Addons>,
    request: tauri::ipc::Request<'_>,
) -> Result<addons::AddonSummary, ErrorInfo> {
    Ok(addons.inspect(&package_bytes(&request)?)?.1)
}

/// Installs or updates an add-on from a package the user agreed to.
#[tauri::command]
async fn install_addon(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<(), ErrorInfo> {
    let bytes = package_bytes(&request)?;
    // Compiling a component takes a while; the window stays responsive meanwhile.
    tauri::async_runtime::spawn_blocking(move || {
        let addons = app.state::<addons::Addons>();
        let (package, _) = addons.inspect(&bytes)?;
        if package.component().is_some() {
            app.state::<AppCore>().install_provider(&package)?;
        }
        addons.install(&package, &bytes)
    })
    .await
    .map_err(|e| ErrorInfo::new("addon", e.to_string(), &[("detail", &e.to_string())]))?
}

/// Removes an installed add-on with its settings and database.
#[tauri::command]
fn uninstall_addon(
    core: State<'_, AppCore>,
    addons: State<'_, addons::Addons>,
    id: String,
) -> Result<(), ErrorInfo> {
    core.uninstall_addon(&id)?;
    addons.uninstall(&id)
}

/// The registry's index, served from `registry/` in the repository; `DOCKPOST_REGISTRY`
/// points elsewhere. Dockpost 0.2 reads `registry/index.json`, which cannot list
/// Dockpost's own add-ons (docs/decisions/0010).
const REGISTRY: &str =
    "https://raw.githubusercontent.com/dockpost/dockpost/main/registry/v2/index.json";

fn registry_url() -> String {
    std::env::var("DOCKPOST_REGISTRY").unwrap_or_else(|_| REGISTRY.to_owned())
}

/// The index last read, which packages downloaded from the registry are checked against.
#[derive(Default)]
struct Registry(Mutex<Option<dockpost_addon::Index>>);

fn registry_error(detail: impl std::fmt::Display) -> ErrorInfo {
    let detail = detail.to_string();
    ErrorInfo::new(
        "registry",
        format!("the add-on registry failed: {detail}"),
        &[("detail", &detail)],
    )
}

/// Reads the registry's index, and remembers the keys it revokes.
#[tauri::command]
async fn registry_index(
    registry: State<'_, Registry>,
    addons: State<'_, addons::Addons>,
) -> Result<dockpost_addon::Index, ErrorInfo> {
    let bytes = dockpost_core::download(&registry_url(), 4 << 20)
        .await
        .map_err(registry_error)?;
    let index =
        dockpost_addon::Index::read(&String::from_utf8_lossy(&bytes)).map_err(registry_error)?;
    addons.set_revoked(index.revoked_keys.clone())?;
    *registry.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(index.clone());
    Ok(index)
}

/// Downloads a listed package and checks it against the index; the shell then shows and
/// installs it like a package file.
#[tauri::command]
async fn registry_download(
    registry: State<'_, Registry>,
    id: String,
    version: String,
) -> Result<tauri::ipc::Response, ErrorInfo> {
    let index = registry
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let index = index.ok_or_else(|| registry_error("the index was not read yet"))?;
    let release = index
        .listing(&id)
        .and_then(|l| l.versions.iter().find(|r| r.version.to_string() == version))
        .ok_or_else(|| registry_error(format!("{id} {version} is not listed")))?;
    let bytes = dockpost_core::download(&release.url, dockpost_addon::MAX_PACKAGE)
        .await
        .map_err(registry_error)?;
    index
        .check(&id, &release.version, &bytes)
        .map_err(registry_error)?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// A listed screenshot, from the registry itself.
#[tauri::command]
async fn registry_image(
    registry: State<'_, Registry>,
    id: String,
    file: String,
) -> Result<tauri::ipc::Response, ErrorInfo> {
    let url = registry
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|index| index.listing(&id)?.image_url(&registry_url(), &file))
        .ok_or_else(|| registry_error(format!("{id} lists no image {file}")))?;
    let bytes = dockpost_core::download(&url, 1 << 20)
        .await
        .map_err(registry_error)?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// A measurement from a build made with `VITE_MEASURE=1`; see docs/decisions/0006.
#[tauri::command]
fn measure_log(line: String) {
    eprintln!("[measure] {line}");
}

#[tauri::command]
fn list_addons(addons: State<'_, addons::Addons>) -> Vec<addons::InstalledAddon> {
    addons.installed()
}

#[tauri::command]
fn link_events(
    window: tauri::Window,
    links: State<'_, messages::Links>,
    channel: Channel<render::Link>,
) {
    links.listen(window.label(), channel);
}

/// Opens a link from a message, after the user confirmed its target in the shell.
#[tauri::command]
fn open_link(app: AppHandle, url: String) -> Result<(), ErrorInfo> {
    let link = render::openable(&url).ok_or_else(|| {
        ErrorInfo::new(
            "not-openable",
            format!("{url} is not a web or mail address"),
            &[("url", &url)],
        )
    })?;
    app.opener().open_url(link.url, None::<&str>).map_err(|e| {
        let detail = e.to_string();
        ErrorInfo::new(
            "open-failed",
            format!("cannot open the link: {detail}"),
            &[("detail", &detail)],
        )
    })
}

/// The emails, events and tasks the top bar's search finds in the cache.
#[tauri::command]
fn search(core: State<'_, AppCore>, query: String, more: bool) -> Result<SearchResults, ErrorInfo> {
    Ok(core.search(&query, more, &jiff::tz::TimeZone::system())?)
}

/// The emails an account's server finds, for what is not on the device.
#[tauri::command]
async fn search_server(
    core: State<'_, AppCore>,
    account: String,
    query: String,
    more: bool,
) -> Result<ServerResults, ErrorInfo> {
    Ok(core
        .search_server(
            &AccountId(account),
            &query,
            more,
            &jiff::tz::TimeZone::system(),
        )
        .await?)
}

/// Tells the window when files were dropped on it. Only Linux needs it, see windows.rs.
#[tauri::command]
fn drop_events(window: tauri::Window, drops: State<'_, windows::Drops>, channel: Channel<usize>) {
    drops.listeners.listen(window.label(), channel);
}

#[tauri::command]
fn sync_events(window: tauri::Window, watchers: State<'_, Watchers>, channel: Channel<SyncEvent>) {
    watchers.channels.listen(window.label(), channel);
}

/// Opens a window that shows only `view`; the shell passes the view that asked.
#[tauri::command]
fn open_view_window(
    app: AppHandle,
    addons: State<'_, addons::Addons>,
    view: String,
    title: String,
    data: serde_json::Value,
) -> Result<(), ErrorInfo> {
    if addons.manifest(&view).is_none() {
        return Err(ErrorInfo::new(
            "unknown-addon",
            format!("there is no add-on {view}"),
            &[("addon", &view)],
        ));
    }
    windows::open(&app, view, &title, data)
}

/// Closes the calling view window and hands `data` to its view in the main window.
#[tauri::command]
fn close_view_window(
    app: AppHandle,
    window: tauri::Window,
    data: serde_json::Value,
) -> Result<(), ErrorInfo> {
    windows::close(&app, &window, data)
}

#[tauri::command]
fn window_returns(
    window: tauri::Window,
    returns: State<'_, windows::Returns>,
    channel: Channel<windows::Closed>,
) {
    returns.listen(window.label(), channel);
}

/// The number on the app's icon, and on the one in a Linux panel; 0 removes it. Windows has no
/// badge count.
#[tauri::command]
fn set_badge(window: tauri::Window, count: i64) {
    #[cfg(not(target_os = "windows"))]
    let _ = window.set_badge_count((count > 0).then_some(count));
    #[cfg(target_os = "linux")]
    panel::set_unread(window.app_handle(), count);
    #[cfg(target_os = "windows")]
    let _ = (window, count);
}

/// Draws everything in this window larger or smaller; the shell remembers the choice.
#[tauri::command]
fn set_zoom(window: tauri::WebviewWindow, factor: f64) {
    let _ = window.set_zoom(factor.clamp(0.5, 3.0));
}

/// The view this window shows and its data, or nothing in the main window.
#[tauri::command]
fn window_view(
    window: tauri::Window,
    views: State<'_, windows::ViewWindows>,
) -> Option<windows::Assignment> {
    views.assignment(window.label())
}

fn use_os_keychain() -> Result<(), keyring_core::Error> {
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(target_os = "windows")]
    let store = windows_native_keyring_store::Store::new()?;
    #[cfg(all(unix, not(target_os = "macos")))]
    let store = zbus_secret_service_keyring_store::Store::new()?;
    keyring_core::set_default_store(store);
    Ok(())
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn Error>> {
    use_os_keychain()?;
    let dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let key = dockpost_core::cache_key()?;
    let cache = Cache::open(&dir.join("cache.db"), &key)?;
    let core = Core::new(cache, ReqwestTransport::new()?);
    let addons = addons::Addons::default();
    // Development builds run Dockpost's own add-ons as built here; installed ones replace them.
    #[cfg(debug_assertions)]
    let (core, addons) = (core.with_dev_providers()?, addons.with_dev_addons()?);
    let core = core.with_addon_data(&dir.join("addons"), key);
    #[cfg(debug_assertions)]
    for package in addons.more_dev_providers() {
        core.install_provider(&package)?;
    }
    // Without XDG user folders Linux names no downloads folder; ~/Downloads is the usual one.
    let downloads = (app.path().download_dir())
        .or_else(|_| app.path().home_dir().map(|home| home.join("Downloads")));
    let core = match downloads {
        Ok(downloads) => core.with_downloads(downloads),
        Err(_) => core,
    };
    let core = core.with_opened(app.path().app_cache_dir()?.join("opened"));
    let (addons, packages) = addons.with_installed(&dir.join("addons").join("packages"));
    for package in packages.iter().filter(|p| p.component().is_some()) {
        if let Err(e) = core.install_provider(package) {
            eprintln!(
                "cannot load the provider {}: {e}",
                package.manifest.id.as_str()
            );
        }
    }
    let accounts = core.accounts()?;
    app.manage(core);
    app.manage(Watchers::default());
    app.manage(messages::Links::default());
    app.manage(addons);
    app.manage(Registry::default());
    app.manage(updates::Pending::default());
    app.manage(windows::ViewWindows::default());
    app.manage(windows::Returns::default());
    app.manage(windows::Drops::default());
    app.manage(GiveUp::default());
    app.manage(desktop::Desktop::default());
    #[cfg(target_os = "linux")]
    app.manage(panel::Panel::default());
    for account in &accounts {
        watch_account(app.handle(), account);
    }
    tauri::async_runtime::spawn(desktop::remind(app.handle().clone()));
    tauri::async_runtime::spawn(desktop::wake(app.handle().clone()));
    let handle = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        let mut since = i64::MIN;
        loop {
            for id in handle.state::<AppCore>().next_due(&mut since).await {
                // A fresh watcher syncs at once: that sends the message, and tries again if it fails.
                watch(&handle, id);
            }
        }
    });
    Ok(())
}

fn main() {
    tauri::Builder::default()
        // First: a second start ends here and brings back the window of the first.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            desktop::show_main(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(messages::link_clicks())
        .register_uri_scheme_protocol(addons::SCHEME, |ctx, request| {
            addons::serve(&ctx.app_handle().state(), request)
        })
        .register_asynchronous_uri_scheme_protocol(
            render::MESSAGE_SCHEME,
            |ctx, request, responder| {
                let app = ctx.app_handle();
                if let Some((token, id)) = messages::image(request.uri().path()) {
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let core = app.state::<AppCore>();
                        responder.respond(messages::serve_image(&core, &token, &id).await);
                    });
                    return;
                }
                let window = ctx.webview_label();
                responder.respond(messages::serve(&app.state(), &app.state(), window, request));
            },
        )
        .setup(setup)
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                let drops = window.app_handle().state::<windows::Drops>();
                drops.dropped(window.label(), paths);
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                if window.label() == windows::MAIN && app.state::<desktop::Desktop>().runs_on() {
                    api.prevent_close();
                    desktop::hide_main(app, window);
                }
            }
            if let tauri::WindowEvent::Destroyed = event {
                let app = window.app_handle();
                app.state::<desktop::Desktop>().forget(window.label());
                app.state::<Watchers>().channels.forget(window.label());
                app.state::<messages::Links>().forget(window.label());
                app.state::<windows::ViewWindows>().forget(window.label());
                app.state::<windows::Returns>().forget(window.label());
                app.state::<windows::Drops>().forget(window.label());
            }
        })
        .invoke_handler(tauri::generate_handler![
            core_info,
            list_accounts,
            account_providers,
            discover_account,
            discover_servers,
            add_account,
            add_account_oauth,
            cancel_sign_in,
            account_identity,
            set_account_identity,
            drop_events,
            set_contract,
            remove_account,
            list_mailboxes,
            sync_events,
            list_addon_views,
            addon_call,
            inspect_addon,
            install_addon,
            uninstall_addon,
            list_addons,
            registry_index,
            registry_download,
            registry_image,
            measure_log,
            link_events,
            open_link,
            open_view_window,
            close_view_window,
            window_returns,
            set_badge,
            set_zoom,
            window_view,
            search,
            search_server,
            desktop::set_desktop,
            desktop::opened_events,
            desktop::quit,
            updates::update_check,
            updates::update_install
        ])
        .build(tauri::generate_context!())
        .expect("Dockpost failed to start")
        .run(|app, event| {
            // A click on the Dock icon while the window is hidden.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                desktop::show_main(app);
            }
            // Quitting right after sending still sends. `code` is set once that is done.
            if let tauri::RunEvent::ExitRequested {
                api, code: None, ..
            } = event
                && app.state::<AppCore>().has_undoable()
            {
                api.prevent_exit();
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    app.state::<AppCore>().send_undoable().await;
                    app.exit(0);
                });
            }
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_window_may_call_every_command_the_app_registers() {
        let main = include_str!("main.rs");
        let build = include_str!("../build.rs");
        let capability = include_str!("../capabilities/main.json");
        let handler = main
            .split("generate_handler![")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .unwrap();

        let commands = handler
            .split(',')
            .map(|c| c.trim().rsplit("::").next().unwrap());
        for command in commands.filter(|c| !c.is_empty()) {
            let permission = format!("\"allow-{}\"", command.replace('_', "-"));
            assert!(
                build.contains(&format!("\"{command}\"")),
                "build.rs lacks {command}"
            );
            assert!(
                capability.contains(&permission),
                "main.json lacks {permission}"
            );
        }
    }
}
