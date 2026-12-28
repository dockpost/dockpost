# 16. Dropped files reach the core on Linux

- Status: accepted; replaces the section on dropped files of [ADR 15](0015-the-core-holds-messages-back-itself.md) for Linux
- Date: 2026-12-28

## Context

Since 0.8.0 the webview takes dropped files on every system and the view passes their content
on. On Linux that depends on the file manager. Thunar, for one, offers only `text/uri-list`:
WebKitGTK gives the page no files and an empty list, so nothing could be attached, and a drop
outside the message opened the file in place of the whole app
([#178](https://github.com/dockpost/dockpost/issues/178)).

Tauri's own drop handler reads the paths from that list. ADR 15 turned it off because it stops
dragging inside the webview, which is so on Windows, but not on Linux.

## Decision

- **On Linux the app takes the drop** (`tauri.linux.conf.json`, `Drops` in `windows.rs`). It
  keeps the paths and tells the view the user dropped on, which attaches them with
  `mail.attach` from `"drop"`. The view learns how many there are, never a path. The shell
  refuses that call from any other view.
- **On Windows and macOS nothing changes**: the view gets the files from the webview.
- **A view refuses every drag from outside that it does not take**, also one that offers only
  addresses, so no drop can leave the view's page.

## Consequences

- A view has to handle both ways. The SDK's `bringsFiles` tells for both whether a drag is one.
- Links dragged from a browser into a message are refused as well: until the drop, WebKitGTK
  does not tell them from files.
