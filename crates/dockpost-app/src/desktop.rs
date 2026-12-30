//! Notifications about new mail, and running on in the background with an icon in the tray.

use std::sync::{Mutex, MutexGuard, PoisonError};

use dockpost_model::{AccountId, Email};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::AppCore;
use crate::windows::{Listeners, MAIN};

/// More new messages than this at once make one notification.
const MAX_SINGLE: usize = 3;
#[cfg(not(target_os = "linux"))]
const TRAY: &str = "main";

/// The user's choices and the words for them, which the shell sets when it starts.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    notify: bool,
    background: bool,
    /// Such as "Open Dockpost" and "Quit", for the tray's menu.
    open: String,
    quit: String,
    /// Such as "{count} new messages".
    several: String,
    no_subject: String,
    /// Says once that Dockpost goes on in the background.
    running: String,
}

#[derive(Default)]
pub struct Desktop {
    settings: Mutex<Option<Settings>>,
    /// The main window's channel for messages opened from a notification.
    opened: Listeners<Opened>,
}

/// A message the user opened from its notification, as the SDK's `show` event names it.
#[derive(Clone, Serialize)]
pub struct Opened {
    account: String,
    email: serde_json::Value,
}

impl Desktop {
    fn settings(&self) -> MutexGuard<'_, Option<Settings>> {
        self.settings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn chosen(&self) -> Option<Settings> {
        self.settings().clone()
    }

    pub fn runs_on(&self) -> bool {
        self.settings().as_ref().is_some_and(|s| s.background)
    }

    /// The words for the icon's menu, open and quit, if there should be an icon.
    #[cfg(target_os = "linux")]
    pub fn menu(&self) -> Option<(String, String)> {
        let settings = self.chosen().filter(|s| s.background)?;
        Some((settings.open, settings.quit))
    }

    pub fn forget(&self, window: &str) {
        self.opened.forget(window);
    }
}

#[tauri::command]
pub fn set_desktop(app: AppHandle, desktop: State<'_, Desktop>, settings: Settings) {
    #[cfg(not(target_os = "linux"))]
    {
        app.remove_tray_by_id(TRAY);
        if settings.background
            && let Err(e) = tray(&app, &settings)
        {
            eprintln!("there is no icon in the tray: {e}");
        }
    }
    *desktop.settings() = Some(settings);
    #[cfg(target_os = "linux")]
    crate::panel::refresh(&app);
}

#[tauri::command]
pub fn opened_events(window: tauri::Window, desktop: State<'_, Desktop>, channel: Channel<Opened>) {
    desktop.opened.listen(window.label(), channel);
}

/// Ends Dockpost, also where closing the window would not.
#[tauri::command]
pub fn quit(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        // Quitting right after sending still sends.
        app.state::<AppCore>().send_undoable().await;
        app.exit(0);
    });
}

#[cfg(not(target_os = "linux"))]
fn tray(app: &AppHandle, settings: &Settings) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{TrayIconBuilder, TrayIconEvent};
    let open = MenuItem::with_id(app, "open", &settings.open, true, None::<&str>)?;
    let close = MenuItem::with_id(app, "quit", &settings.quit, true, None::<&str>)?;
    let mut icon = TrayIconBuilder::with_id(TRAY)
        .tooltip("Dockpost")
        .menu(&Menu::with_items(app, &[&open, &close])?)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "quit" => quit(app.clone()),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            use tauri::tray::{MouseButton, MouseButtonState};
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
                && !cfg!(target_os = "macos")
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(image) = app.default_window_icon() {
        icon = icon.icon(image.clone());
    }
    icon.build(app).map(drop)
}

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Brings the window to the front with the panel's `token`, without which Wayland leaves a window
/// that is open behind others where it is.
#[cfg(target_os = "linux")]
pub fn show_main_with(app: &AppHandle, token: Option<String>) {
    use gtk::prelude::GtkWindowExt;
    let shown = app.clone();
    let _ = app.run_on_main_thread(move || {
        let window = shown.get_webview_window(MAIN);
        if let (Some(token), Some(Ok(window))) = (token, window.map(|w| w.gtk_window())) {
            window.set_startup_id(&token);
        }
        show_main(&shown);
    });
}

/// Hides the main window instead of closing it; the first time ever it says so.
pub fn hide_main(app: &AppHandle, window: &tauri::Window) {
    let _ = window.hide();
    let Ok(said) = app.path().app_data_dir().map(|d| d.join("background-said")) else {
        return;
    };
    if let Some(settings) = app.state::<Desktop>().chosen()
        && !said.exists()
        && std::fs::write(&said, "").is_ok()
    {
        notify("Dockpost".to_owned(), settings.running, app.clone(), None);
    }
}

/// Tells of the mail that came into the account's inbox, unless the user is looking at Dockpost.
pub fn tell_of_mail(app: &AppHandle, account: &AccountId) {
    let desktop = app.state::<Desktop>();
    // Before the shell has said what the user chose, the news waits for the next sync.
    let Some(settings) = desktop.chosen() else {
        return;
    };
    let new = match app.state::<AppCore>().new_mail(account) {
        Ok(new) if !new.is_empty() && settings.notify => new,
        _ => return,
    };
    // Without a window manager to say otherwise, a hidden window still counts as focused.
    let looking = (app.webview_windows().values())
        .any(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false));
    if looking {
        return;
    }
    for (title, body, email) in notices(&new, &settings) {
        let opens = email.map(|email| (account.clone(), email));
        notify(title, body, app.clone(), opens);
    }
}

/// The notifications for new mail: title, text and the message each opens.
fn notices(new: &[Email], settings: &Settings) -> Vec<(String, String, Option<String>)> {
    let sender = |email: &Email| {
        let from = email.from.first();
        let name = from.and_then(|a| a.name.clone().filter(|n| !n.trim().is_empty()));
        name.or_else(|| from.map(|a| a.email.clone()))
            .unwrap_or_else(|| "Dockpost".to_owned())
    };
    if new.len() > MAX_SINGLE {
        let mut senders: Vec<String> = Vec::new();
        for name in new.iter().map(sender) {
            if !senders.contains(&name) {
                senders.push(name);
            }
        }
        senders.truncate(MAX_SINGLE);
        let title = settings.several.replace("{count}", &new.len().to_string());
        return vec![(title, senders.join(", "), None)];
    }
    let one = |email: &Email| {
        let subject = Some(&email.subject).filter(|s| !s.trim().is_empty());
        let body = subject.unwrap_or(&settings.no_subject).clone();
        (sender(email), body, Some(email.remote_id.clone()))
    };
    // The newest comes last, on top of the others.
    new.iter().rev().map(one).collect()
}

/// Shows a notification; clicking it brings the window back, with the message `opens` names.
fn notify(title: String, body: String, app: AppHandle, opens: Option<(AccountId, String)>) {
    // Waiting for the click blocks a thread until the notification is gone.
    std::thread::spawn(move || {
        let clicked = move || {
            show_main(&app);
            let Some((account, email)) = &opens else {
                return;
            };
            if let Ok(Some(view)) = app.state::<AppCore>().email_view(account, email) {
                let account = account.0.clone();
                let opened = Opened {
                    account,
                    email: view,
                };
                app.state::<Desktop>().opened.send_to(MAIN, opened);
            }
        };
        if let Err(e) = show(&title, &body, clicked) {
            eprintln!("cannot show a notification: {e}");
        }
    });
}

#[cfg(target_os = "linux")]
fn show(title: &str, body: &str, clicked: impl Fn()) -> Result<(), String> {
    // Where the text may hold markup, what a sender wrote must not count as such.
    let markup =
        notify_rust::get_capabilities().is_ok_and(|all| all.iter().any(|c| c == "body-markup"));
    let body = if markup {
        body.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    } else {
        body.to_owned()
    };
    let shown = notify_rust::Notification::new()
        .appname("Dockpost")
        .summary(title)
        .body(&body)
        .icon("dockpost")
        .hint(notify_rust::Hint::DesktopEntry("Dockpost".to_owned()))
        .hint(notify_rust::Hint::Category("email.arrived".to_owned()))
        .action("default", "Open")
        .show()
        .map_err(|e| e.to_string())?;
    shown.wait_for_action(|action| {
        if action == "default" {
            clicked();
        }
    });
    Ok(())
}

#[cfg(target_os = "macos")]
fn show(title: &str, body: &str, clicked: impl Fn()) -> Result<(), String> {
    use mac_notification_sys::{Notification, NotificationResponse};
    static NAMED: std::sync::Once = std::sync::Once::new();
    NAMED.call_once(|| {
        let _ = mac_notification_sys::set_application("app.dockpost.desktop");
    });
    let answer = Notification::new()
        .title(title)
        .message(body)
        .default_sound()
        .wait_for_click(true)
        .send()
        .map_err(|e| e.to_string())?;
    if answer == NotificationResponse::Click {
        clicked();
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn show(title: &str, body: &str, clicked: impl Fn() + Send + 'static) -> Result<(), String> {
    // The installers' shortcut carries this ID, which Windows wants from whoever notifies.
    tauri_winrt_notification::Toast::new("app.dockpost.desktop")
        .title(title)
        .text1(body)
        .on_activated(move |_| {
            clicked();
            Ok(())
        })
        .show()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(id: &str, name: Option<&str>, subject: &str) -> Email {
        Email {
            account: AccountId("a".to_owned()),
            remote_id: id.to_owned(),
            thread: id.to_owned(),
            mailboxes: Vec::new(),
            flags: Default::default(),
            from: vec![dockpost_model::Address {
                name: name.map(str::to_owned),
                email: "sam@example.org".to_owned(),
            }],
            to: Vec::new(),
            subject: subject.to_owned(),
            received_at: dockpost_model::Timestamp::UNIX_EPOCH,
            preview: String::new(),
            size: 0,
            has_attachment: false,
        }
    }

    #[test]
    fn a_few_messages_get_a_notification_each_and_many_get_one() {
        let settings = Settings {
            notify: true,
            background: true,
            open: String::new(),
            quit: String::new(),
            several: "{count} new messages".to_owned(),
            no_subject: "(no subject)".to_owned(),
            running: String::new(),
        };
        let few = [email("new", Some("Sam"), "Hi"), email("old", None, " ")];

        let shown = notices(&few, &settings);
        let sam = ("Sam".to_owned(), "Hi".to_owned(), Some("new".to_owned()));
        assert_eq!(shown[1], sam);
        assert_eq!(shown[0].0, "sam@example.org");
        assert_eq!(shown[0].1, "(no subject)");

        let many = [&few[..], &few[..], &few[..]].concat();
        let senders = "Sam, sam@example.org".to_owned();
        let one = ("6 new messages".to_owned(), senders, None);
        assert_eq!(notices(&many, &settings), [one]);
    }
}
