//! Dockpost's icon in a Linux panel: a left click opens Dockpost, a right click its menu, and the
//! icon shows how many messages are unread. Tauri's own tray icon can do neither on Linux.

use std::sync::atomic::{AtomicI64, Ordering};

use ksni::menu::StandardItem;
use ksni::{Handle, Icon, MenuItem, ToolTip, TrayMethods};
use tauri::{AppHandle, Manager};

use crate::desktop::{self, Desktop};

#[derive(Default)]
pub struct Panel {
    icon: tokio::sync::Mutex<Option<Handle<Tray>>>,
    unread: AtomicI64,
}

/// Shows the icon, in the words the user's language has, or takes it away.
pub fn refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let panel = app.state::<Panel>();
        let mut icon = panel.icon.lock().await;
        if let Some(old) = icon.take() {
            old.shutdown().await;
        }
        // Read only now: of several changes in a row, the last one counts.
        let Some((open, quit)) = app.state::<Desktop>().menu() else {
            return;
        };
        let unread = panel.unread.load(Ordering::Relaxed);
        let tray = Tray {
            app: app.clone(),
            open,
            quit,
            unread,
        };
        // Dockpost can start before the panel does.
        match tray.assume_sni_available(true).spawn().await {
            Ok(shown) => *icon = Some(shown),
            Err(e) => eprintln!("there is no icon in the panel: {e}"),
        }
    });
}

pub fn set_unread(app: &AppHandle, count: i64) {
    let app = app.clone();
    app.state::<Panel>().unread.store(count, Ordering::Relaxed);
    tauri::async_runtime::spawn(async move {
        let panel = app.state::<Panel>();
        if let Some(icon) = &*panel.icon.lock().await {
            let unread = &panel.unread;
            icon.update(|tray| tray.unread = unread.load(Ordering::Relaxed))
                .await;
        }
    });
}

struct Tray {
    app: AppHandle,
    open: String,
    quit: String,
    unread: i64,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "dockpost".to_owned()
    }

    fn title(&self) -> String {
        match self.unread {
            ..=0 => "Dockpost".to_owned(),
            unread => format!("Dockpost ({unread})"),
        }
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.title(),
            ..ToolTip::default()
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let image = tauri::include_image!("icons/128x128.png");
        let mut data = image.rgba().to_vec();
        if self.unread > 0 {
            draw_count(&mut data, image.width() as usize, self.unread);
        }
        // From RGBA to ARGB.
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        vec![Icon {
            width: image.width() as i32,
            height: image.height() as i32,
            data,
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        desktop::show_main_with(&self.app, token);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: &String, run: fn(&mut Self)| {
            StandardItem {
                label: label.clone(),
                activate: Box::new(move |tray: &mut Self, _| run(tray)),
                ..StandardItem::default()
            }
            .into()
        };
        vec![
            item(&self.open, |tray| desktop::show_main(&tray.app)),
            item(&self.quit, |tray| desktop::quit(tray.app.clone())),
        ]
    }
}

/// Digits and a plus, five pixels wide and seven high, a row a number.
const GLYPHS: [[u8; 7]; 10] = [
    [
        0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000,
    ], // +
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
];

/// Draws a red disc with the count, "9+" from ten on, into the upper right of a square image.
fn draw_count(rgba: &mut [u8], size: usize, count: i64) {
    let glyphs: &[usize] = match count {
        1..=9 => &[count as usize],
        _ => &[9, 0],
    };
    let radius = size * 5 / 16;
    let (cx, cy) = (size - radius - 1, radius);
    // Large, as a panel shrinks the image to a fifth.
    let scale = size / if glyphs.len() == 1 { 16 } else { 25 };
    let width = (glyphs.len() * 6 - 1) * scale;
    let (left, top) = (cx - width / 2, cy - 7 * scale / 2);
    let ink = |x: usize, y: usize| {
        let (Some(x), Some(y)) = (x.checked_sub(left), y.checked_sub(top)) else {
            return false;
        };
        let (column, row) = (x / scale, y / scale);
        let glyph = glyphs.get(column / 6).filter(|_| column % 6 < 5 && row < 7);
        glyph.is_some_and(|&g| GLYPHS[g][row] >> (4 - column % 6) & 1 == 1)
    };
    for y in 0..=2 * radius {
        for x in cx - radius..size {
            if x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2) > radius.pow(2) {
                continue;
            }
            let color = if ink(x, y) {
                [255, 255, 255, 255]
            } else {
                [214, 48, 49, 255]
            };
            rgba[(y * size + x) * 4..][..4].copy_from_slice(&color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::draw_count;

    fn drawn(size: usize, count: i64) -> Vec<u8> {
        let mut image = vec![0; size * size * 4];
        draw_count(&mut image, size, count);
        image
    }

    #[test]
    fn the_count_is_drawn_into_the_corner_and_ends_at_nine_plus() {
        let nine = drawn(128, 9);
        assert!(nine.chunks(4).any(|p| p == [255; 4]), "no digit");
        assert_ne!(drawn(128, 1), drawn(128, 2));
        assert_ne!(nine, drawn(128, 10));
        assert_eq!(drawn(128, 10), drawn(128, 5000));
        // The lower left keeps the app's own icon.
        assert_eq!(&nine[127 * 128 * 4..][..4], &[0; 4]);
    }
}
