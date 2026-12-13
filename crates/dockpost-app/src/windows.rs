//! Windows of their own for add-on views, and the per-window channels every window of
//! the shell listens on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use dockpost_core::ErrorInfo;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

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

fn refused(message: &str) -> ErrorInfo {
    ErrorInfo::new("invalid-params", message.to_owned(), &[("detail", message)])
}

/// Opens a window with the shell showing only `view`, which gets `data` when it connects.
/// The shell names `view` itself: a view can only open windows of its own.
pub fn open(app: &AppHandle, view: String, title: &str, data: Value) -> Result<(), ErrorInfo> {
    if serde_json::to_vec(&data).map_or(true, |bytes| bytes.len() > MAX_DATA) {
        return Err(refused("the window's data is larger than 16 KiB"));
    }
    let windows = app.state::<ViewWindows>();
    if windows.open().len() >= MAX_WINDOWS {
        return Err(refused("too many windows are open"));
    }
    let label = format!("view-{}", windows.next.fetch_add(1, Ordering::Relaxed));
    let title: String = title
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    windows
        .open()
        .insert(label.clone(), Assignment { view, data });
    let built = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into()))
        .title(if title.is_empty() { "Dockpost" } else { &title })
        .inner_size(860.0, 720.0)
        .min_inner_size(480.0, 360.0)
        .build();
    if let Err(e) = built {
        windows.forget(&label);
        let detail = e.to_string();
        return Err(ErrorInfo::new(
            "window",
            format!("cannot open the window: {detail}"),
            &[("detail", &detail)],
        ));
    }
    Ok(())
}
