//! Windows of their own for add-on views, and the per-window channels every window of
//! the shell listens on.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use dockpost_core::ErrorInfo;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

/// Files dropped on a window that its view has not taken yet. Only on Linux: file managers
/// there may hand the web view an address it cannot read, so the paths come from the window
/// itself. Elsewhere that would turn off dragging inside views, and views get the files.
#[derive(Default)]
pub struct Drops {
    pub listeners: Listeners<usize>,
    waiting: Mutex<HashMap<String, Vec<PathBuf>>>,
}

impl Drops {
    fn waiting(&self) -> MutexGuard<'_, HashMap<String, Vec<PathBuf>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps what was dropped, unless it is no file, such as a link from a browser.
    pub fn dropped(&self, window: &str, paths: &[PathBuf]) {
        let files: Vec<_> = paths.iter().filter(|p| p.is_file()).cloned().collect();
        if !files.is_empty() {
            let count = files.len();
            self.waiting().insert(window.to_owned(), files);
            self.listeners.send_to(window, count);
        }
    }

    /// The files dropped last, once.
    pub fn take(&self, window: &str) -> Vec<PathBuf> {
        self.waiting().remove(window).unwrap_or_default()
    }

    pub fn forget(&self, window: &str) {
        self.waiting().remove(window);
        self.listeners.forget(window);
    }
}

/// One channel per window, by its label.
pub struct Listeners<T>(Mutex<HashMap<String, Channel<T>>>);

impl<T> Default for Listeners<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Serialize + Clone> Listeners<T> {
    fn channels(&self) -> MutexGuard<'_, HashMap<String, Channel<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The window's channel; a second one from the same window replaces the first.
    pub fn listen(&self, window: &str, channel: Channel<T>) {
        self.channels().insert(window.to_owned(), channel);
    }

    pub fn send_to(&self, window: &str, message: T) {
        if let Some(channel) = self.channels().get(window) {
            let _ = channel.send(message);
        }
    }

    pub fn send_all(&self, message: &T) {
        for channel in self.channels().values() {
            let _ = channel.send(message.clone());
        }
    }

    pub fn forget(&self, window: &str) {
        self.channels().remove(window);
    }
}

/// What a view window shows: the view, and the data the view opened it with.
#[derive(Clone, Serialize)]
pub struct Assignment {
    view: String,
    data: Value,
}

/// The open view windows, by label.
#[derive(Default)]
pub struct ViewWindows {
    open: Mutex<HashMap<String, Assignment>>,
    next: AtomicU64,
}

/// Enough for a reference and a few fields to show at once; the rest the view loads.
const MAX_DATA: usize = 16 * 1024;
/// A view that opens windows in a loop stops here.
const MAX_WINDOWS: usize = 20;

impl ViewWindows {
    fn open(&self) -> MutexGuard<'_, HashMap<String, Assignment>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn assignment(&self, window: &str) -> Option<Assignment> {
        self.open().get(window).cloned()
    }

    pub fn forget(&self, window: &str) {
        self.open().remove(window);
    }
}

/// A view window the view closed, and what it handed back to the main window.
#[derive(Clone, Serialize)]
pub struct Closed {
    view: String,
    data: Value,
}

/// The main window's channel for windows that close through their view.
pub type Returns = Listeners<Closed>;

/// The main window's label, as in tauri.conf.json.
pub const MAIN: &str = "main";

fn refused(message: &str) -> ErrorInfo {
    ErrorInfo::new("invalid-params", message.to_owned(), &[("detail", message)])
}

fn too_large(data: &Value) -> bool {
    serde_json::to_vec(data).map_or(true, |bytes| bytes.len() > MAX_DATA)
}

/// Closes `window`, a view window, and hands `data` to the same view in the main window.
pub fn close(app: &AppHandle, window: &tauri::Window, data: Value) -> Result<(), ErrorInfo> {
    if too_large(&data) {
        return Err(refused("the data is larger than 16 KiB"));
    }
    let Some(Assignment { view, .. }) = app.state::<ViewWindows>().assignment(window.label())
    else {
        return Err(refused("only a window of its own closes this way"));
    };
    app.state::<Returns>().send_to(MAIN, Closed { view, data });
    window.close().map_err(|e| {
        let detail = e.to_string();
        ErrorInfo::new(
            "window",
            format!("cannot close the window: {detail}"),
            &[("detail", &detail)],
        )
    })
}

/// Opens a window with the shell showing only `view`, which gets `data` when it connects.
/// The shell names `view` itself: a view can only open windows of its own.
pub fn open(app: &AppHandle, view: String, title: &str, data: Value) -> Result<(), ErrorInfo> {
    if too_large(&data) {
        return Err(refused("the window's data is larger than 16 KiB"));
    }
    let windows = app.state::<ViewWindows>();
    if windows.open().len() >= MAX_WINDOWS {
        return Err(refused("too many windows are open"));
    }
    let label = format!("view-{}", windows.next.fetch_add(1, Ordering::Relaxed));
    let title = caption(title);
    windows
        .open()
        .insert(label.clone(), Assignment { view, data });
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into()))
        .title(title)
        .inner_size(860.0, 720.0)
        .min_inner_size(480.0, 360.0);
    // As `dragDropEnabled` in tauri.conf.json and tauri.linux.conf.json; see `Drops`.
    #[cfg(not(target_os = "linux"))]
    let builder = builder.disable_drag_drop_handler();
    if let Err(e) = builder.build() {
        windows.forget(&label);
        return Err(cannot_open(&e));
    }
    Ok(())
}

/// Opens a rendered message in a window of its own and prints it once it is all there. The
/// window has no part in the shell: no capability names it, so nothing in it reaches the core.
pub fn print(app: &AppHandle, title: &str, url: &str) -> Result<(), ErrorInfo> {
    let printing = app.webview_windows();
    if printing.keys().filter(|l| l.starts_with("print-")).count() >= MAX_WINDOWS {
        return Err(refused("too many windows are open"));
    }
    let number = &app.state::<ViewWindows>().next;
    let label = format!("print-{}", number.fetch_add(1, Ordering::Relaxed));
    let url = url.parse().map_err(|_| refused("not a message"))?;
    WebviewWindowBuilder::new(app, label, WebviewUrl::CustomProtocol(url))
        .title(caption(title))
        .inner_size(860.0, 720.0)
        .on_page_load(|window, load| {
            // The end-to-end tests cannot reach a system dialog; a release never reads this.
            #[cfg(debug_assertions)]
            if std::env::var_os("DOCKPOST_SKIP_PRINT_DIALOG").is_some() {
                return;
            }
            if load.event() == PageLoadEvent::Finished
                && let Err(e) = show_print_dialog(&window)
            {
                eprintln!("cannot print: {e}");
            }
        })
        .build()
        .and_then(|window| {
            #[cfg(target_os = "linux")]
            close_on_escape(&window)?;
            let _ = window;
            Ok(())
        })
        .map_err(|e| cannot_open(&e))
}

// ponytail: elsewhere the window stays until the user closes it; needs native code per system.
#[cfg(not(target_os = "linux"))]
fn show_print_dialog(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    window.print()
}

/// The system's dialog, and the end of the window once the user is done with it.
#[cfg(target_os = "linux")]
fn show_print_dialog(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    use webkit2gtk::{PrintOperation, PrintOperationExt, PrintOperationResponse};
    let shown = window.clone();
    window.with_webview(move |webview| {
        let print = PrintOperation::new(&webview.inner());
        let printed = shown.clone();
        print.connect_finished(move |_| drop(printed.close()));
        if print.run_dialog(shown.gtk_window().ok().as_ref()) == PrintOperationResponse::Cancel {
            let _ = shown.close();
        }
    })
}

/// Its page runs no scripts, so the window itself listens for the key.
#[cfg(target_os = "linux")]
fn close_on_escape(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    let shown = window.clone();
    window.run_on_main_thread(move || {
        use gtk::prelude::WidgetExt;
        let Ok(gtk_window) = shown.gtk_window() else {
            return;
        };
        gtk_window.connect_key_press_event(move |_, key| {
            if key.keyval() == gtk::gdk::keys::constants::Escape {
                let _ = shown.close();
            }
            gtk::glib::Propagation::Proceed
        });
    })
}

fn caption(title: &str) -> String {
    let title: String = title
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    if title.is_empty() {
        "Dockpost".to_owned()
    } else {
        title
    }
}

fn cannot_open(error: &tauri::Error) -> ErrorInfo {
    let detail = error.to_string();
    ErrorInfo::new(
        "window",
        format!("cannot open the window: {detail}"),
        &[("detail", &detail)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_files_wait_for_their_window_and_are_taken_once() {
        let file = std::env::temp_dir().join(format!("dockpost-drop-{}", std::process::id()));
        std::fs::write(&file, "notes").unwrap();
        let drops = Drops::default();

        drops.dropped(
            "main",
            &[file.clone(), PathBuf::from("https:/example.com/page")],
        );

        assert!(drops.take("view-1").is_empty());
        assert_eq!(drops.take("main"), std::slice::from_ref(&file));
        assert!(drops.take("main").is_empty());
        std::fs::remove_file(file).unwrap();
    }
}
