import { quietContextMenu, refuseStrayFiles } from "@dockpost/sdk";
import { invoke } from "@tauri-apps/api/core";
import { mount } from "svelte";

import App from "./App.svelte";
import "./lib/tokens.css";
import { errorMessage, HELP, openLink, quit, windowView } from "./lib/core";
import { language, t } from "./lib/i18n.svelte";
import { notify, registerCommand, shell } from "./lib/shell.svelte";
import { applyTheme, loadTheme, saveTheme, type Theme } from "./lib/theme";
import { followZoom, setZoom, stepped, zoom } from "./lib/zoom.svelte";
import ViewWindow from "./ViewWindow.svelte";

applyTheme(loadTheme(localStorage));
followZoom();
quietContextMenu();
refuseStrayFiles();

// Another window changed the theme or language; this one follows.
window.addEventListener("storage", (event) => {
  if (event.key === "dockpost.theme") applyTheme(loadTheme(localStorage));
  if (event.key === "dockpost.language") language.chosen = event.newValue;
});

for (const theme of ["system", "light", "dark"] as const satisfies readonly Theme[]) {
  registerCommand({
    id: `theme-${theme}`,
    get title() {
      return t("command.theme", { theme: t(`theme.${theme}`) });
    },
    run: () => {
      saveTheme(localStorage, theme);
      applyTheme(theme);
    },
  });
}

registerCommand({
  id: "accounts",
  get title() {
    return t("command.accounts");
  },
  run: () => {
    shell.sheet = "accounts";
  },
});

registerCommand({
  id: "settings",
  get title() {
    return t("command.settings");
  },
  run: () => {
    shell.sheet = "settings";
  },
});

registerCommand({
  id: "setup",
  get title() {
    return t("command.setup");
  },
  run: () => {
    shell.setup = 0;
  },
});

for (const [id, step] of [["zoomIn", 1], ["zoomOut", -1], ["zoomReset", 0]] as const) {
  registerCommand({
    id,
    get title() {
      return t(`command.${id}`);
    },
    run: () => setZoom(stepped(zoom.level, step)),
  });
}

registerCommand({
  id: "shortcuts",
  get title() {
    return t("command.shortcuts");
  },
  run: () => {
    shell.sheet = "shortcuts";
  },
});

registerCommand({
  id: "help",
  get title() {
    return t("command.help");
  },
  run: () => openLink(HELP).catch((e) => notify(errorMessage(e))),
});

registerCommand({
  id: "about",
  get title() {
    return t("command.about");
  },
  run: async () => {
    try {
      const info = await invoke<{ name: string; version: string }>("core_info");
      notify(`${info.name} ${info.version}`);
    } catch {
      notify(t("core.unreachable"));
    }
  },
});

registerCommand({
  id: "quit",
  get title() {
    return t("command.quit");
  },
  run: quit,
});

const target = document.getElementById("app");
if (!target) throw new Error("missing #app element");
// Outside the app, such as in a plain browser, there is no core to ask: the main window.
const assignment = await windowView().catch(() => null);
if (assignment) mount(ViewWindow, { target, props: { assignment } });
else mount(App, { target });
