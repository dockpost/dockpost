# 19. Dockpost runs on when its window is closed

- Status: accepted
- Date: 2026-12-29

## Context

Mail is only news if someone says so. Dockpost synced in the background, but only while its
window was open, and never told of new mail
([#196](https://github.com/dockpost/dockpost/issues/196)).

## Decision

**Closing the main window hides it.** Dockpost keeps syncing, with an icon in the system's tray
to open or quit it. The first time, a notification says so. Starting Dockpost again brings the
window back instead of starting a second one: some desktops, such as GNOME, show no tray icons
without an extension. For the same reason "Quit Dockpost" is in the command palette too.

**The core decides what is news, the app shows it.** News is unread mail in the inbox that
arrived after the last look; what the first sync brings is not. Up to three messages get a
notification each, more get one together, and none shows while Dockpost has the focus. A click
opens the message. Views have no part in it, so notifications need no permission and work while
no view is loaded.

**Both are on at first and can be turned off in the settings.**

**The app calls each system's notifications itself** (`notify-rust`, `mac-notification-sys`,
`tauri-winrt-notification`). Tauri's notification plugin, which builds on the same libraries,
reports no clicks on desktops.

## Consequences

- Dockpost and its webview stay in memory after the window is closed.
- A message still held back for undoing goes out before Dockpost quits, as it did before.
- On Linux the icon comes from `ksni` instead of Tauri since 0.16, which needs no library of the
  system, opens Dockpost on a left click and shows the unread count
  ([#244](https://github.com/dockpost/dockpost/issues/244)). In a desktop without a place for such
  icons, Dockpost runs on without one.
