//! Notifications about new mail and events, and running on in the background with an icon in the tray.

use std::sync::{Mutex, MutexGuard, PoisonError};

use dockpost_core::{Reminder, Synced};
use dockpost_model::{AccountId, Email, EventTime, TimeZone, Timestamp};
use jiff::ZonedDateTime;
use jiff::fmt::strtime;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::windows::{Listeners, MAIN};
use crate::{AppCore, Watchers};

/// More new messages than this at once make one notification.
const MAX_SINGLE: usize = 3;
/// How long a reminder or a snoozed message may come late.
const REMINDER_CHECK: std::time::Duration = std::time::Duration::from_secs(20);
#[cfg(not(target_os = "linux"))]
const TRAY: &str = "main";

/// The user's choices and the words for them, which the shell sets when it starts.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    notify: bool,
    remind: bool,
    background: bool,
    /// Such as "Open Dockpost" and "Quit", for the tray's menu.
    open: String,
    quit: String,
    /// Such as "{count} new messages".
    several: String,
    no_subject: String,
    no_title: String,
    /// How the user's language writes a time and a date, for `strftime`.
    time: String,
    date: String,
    /// Says once that Dockpost goes on in the background.
    running: String,
}

#[derive(Default)]
pub struct Desktop {
    settings: Mutex<Option<Settings>>,
    /// The main window's channel for what the user opens from a notification, as the data of the
    /// SDK's `show` event.
    opened: Listeners<Value>,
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
pub fn opened_events(window: tauri::Window, desktop: State<'_, Desktop>, channel: Channel<Value>) {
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
        Ok(new) if !new.is_empty() => new,
        _ => return,
    };
    tell(app, account, &new, &settings);
}

fn tell(app: &AppHandle, account: &AccountId, emails: &[Email], settings: &Settings) {
    if !settings.notify {
        return;
    }
    // Without a window manager to say otherwise, a hidden window still counts as focused.
    let looking = (app.webview_windows().values())
        .any(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false));
    if looking {
        return;
    }
    for (title, body, email) in notices(emails, settings) {
        let opens = email.map(|email| Opens::Email(account.clone(), email));
        notify(title, body, app.clone(), opens);
    }
}

/// Reminds of events for as long as the app runs, also while the user is looking at Dockpost.
pub async fn remind(app: AppHandle) {
    let mut since = None;
    loop {
        tokio::time::sleep(REMINDER_CHECK).await;
        // Before the shell has said what the user chose, reminders wait.
        let Some(settings) = app.state::<Desktop>().chosen() else {
            continue;
        };
        let now = ZonedDateTime::now();
        let due =
            app.state::<AppCore>()
                .due_reminders(&mut since, now.timestamp(), now.time_zone());
        match due {
            Ok(due) if settings.remind => {
                for reminder in due {
                    let (title, body) = reminder_text(&reminder, &settings, &now);
                    let opens = Some(Opens::Event(reminder.view));
                    notify(title, body, app.clone(), opens);
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("cannot look for reminders: {e}"),
        }
    }
}

/// Brings snoozed messages back when their time comes, for as long as the app runs.
pub async fn wake(app: AppHandle) {
    loop {
        match app.state::<AppCore>().wake_snoozed().await {
            Ok(woken) => {
                for (account, emails) in woken {
                    (app.state::<Watchers>()).changed(&account, Some(Synced::Mail));
                    if let Some(settings) = app.state::<Desktop>().chosen() {
                        tell(&app, &account, &emails, &settings);
                    }
                }
            }
            Err(e) => eprintln!("cannot bring back snoozed messages: {e}"),
        }
        tokio::time::sleep(REMINDER_CHECK).await;
    }
}

/// The event's title, and when and where it is: its day only if that is not today.
fn reminder_text(
    reminder: &Reminder,
    settings: &Settings,
    now: &ZonedDateTime,
) -> (String, String) {
    let event = &reminder.event;
    let at = |start: Timestamp, zone: TimeZone, timed: bool| {
        let start = start.to_zoned_datetime(zone);
        let date = !timed || start.date() != now.date();
        let write = |pattern: &str| strtime::format(pattern, &start).unwrap_or_default();
        let date = date.then(|| write(&settings.date));
        let time = timed.then(|| write(&settings.time));
        [date, time].into_iter().flatten().collect::<Vec<_>>()
    };
    let mut lines = match event.time {
        EventTime::Timed { start, .. } => at(start, now.time_zone().clone(), true),
        EventTime::AllDay { start, .. } => match start.to_zoned_datetime(TimeZone::UTC) {
            Ok(start) => at(start.timestamp(), TimeZone::UTC, false),
            Err(_) => Vec::new(),
        },
    };
    lines.extend(Some(event.location.clone()).filter(|l| !l.trim().is_empty()));
    let title = Some(&event.title).filter(|t| !t.trim().is_empty());
    let title = title.unwrap_or(&settings.no_title).clone();
    (title, lines.join(" · "))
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

/// What a click on a notification shows.
enum Opens {
    Email(AccountId, String),
    /// The event as views get it.
    Event(Value),
}

/// Shows a notification; clicking it brings the window back, with what it `opens`.
fn notify(title: String, body: String, app: AppHandle, opens: Option<Opens>) {
    // Waiting for the click blocks a thread until the notification is gone.
    std::thread::spawn(move || {
        let clicked = move || {
            show_main(&app);
            let shown = match &opens {
                None => return,
                Some(Opens::Event(event)) => json!({ "kind": "event", "event": event }),
                Some(Opens::Email(account, email)) => {
                    match app.state::<AppCore>().email_view(account, email) {
                        Ok(Some(view)) => {
                            json!({ "kind": "email", "account": account.0, "email": view })
                        }
                        _ => return,
                    }
                }
            };
            app.state::<Desktop>().opened.send_to(MAIN, shown);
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

    fn settings() -> Settings {
        Settings {
            notify: true,
            remind: true,
            background: true,
            open: String::new(),
            quit: String::new(),
            several: "{count} new messages".to_owned(),
            no_subject: "(no subject)".to_owned(),
            no_title: "(no title)".to_owned(),
            time: "%-I:%M %p".to_owned(),
            date: "%d/%m/%Y".to_owned(),
            running: String::new(),
        }
    }

    #[test]
    fn a_reminder_says_when_and_where() {
        let text = |title: &str, location: &str, time: EventTime| {
            let event = dockpost_model::Event {
                account: AccountId("a".to_owned()),
                remote_id: "e".to_owned(),
                calendar: "c".to_owned(),
                series: None,
                title: title.to_owned(),
                location: location.to_owned(),
                description: String::new(),
                time,
                time_zone: None,
                busy: true,
            };
            let view = Value::Null;
            let now = "2027-01-04T09:00[Europe/Berlin]".parse().unwrap();
            reminder_text(&Reminder { event, view }, &settings(), &now)
        };
        let timed = |start: &str| EventTime::Timed {
            start: start.parse().unwrap(),
            end: "2027-01-06T00:00:00Z".parse().unwrap(),
        };
        let day = EventTime::AllDay {
            start: "2027-01-04".parse().unwrap(),
            end: "2027-01-05".parse().unwrap(),
        };

        let today = text("Standup", "Room 4", timed("2027-01-04T08:15:00Z"));
        assert_eq!(today, ("Standup".to_owned(), "9:15 AM · Room 4".to_owned()));
        let tomorrow = text(" ", "", timed("2027-01-05T12:00:00Z"));
        let expected = "05/01/2027 · 1:00 PM".to_owned();
        assert_eq!(tomorrow, ("(no title)".to_owned(), expected));
        assert_eq!(text("Fair", "", day).1, "04/01/2027");
    }

    #[test]
    fn a_few_messages_get_a_notification_each_and_many_get_one() {
        let settings = settings();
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
