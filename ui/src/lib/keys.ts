import { shell } from "./shell.svelte";
import { setZoom, stepped, zoom } from "./zoom.svelte";

/** The parts of the window F6 moves through, and what takes the focus in each. */
const PANES = [
  ["main", ".view:not([hidden]) iframe, .store input"],
  ["nav.rail", "[aria-current], button"],
  ["header.top-bar", "input"],
] as const;

function nextPane(): void {
  if (document.querySelector("dialog[open]")) return;
  const at = PANES.findIndex(([pane]) => document.querySelector(pane)?.contains(document.activeElement));
  for (let i = 1; i <= PANES.length; i++) {
    const [pane, target] = PANES[(at + i) % PANES.length]!;
    const element = document.querySelector<HTMLElement>(`${pane} :is(${target})`);
    if (element) return element.focus();
  }
}

/** Does what a key of the shell asks for, pressed here or in a view. Says whether it knew the call. */
export function shellCall(method: string, params: unknown): boolean {
  if (method === "shell.palette") shell.paletteOpen = true;
  else if (method === "shell.focus") nextPane();
  else if (method === "shell.shortcuts") shell.sheet ??= "shortcuts";
  else if (method === "shell.zoom") setZoom(stepped(zoom.level, Number((params as { step?: unknown } | null)?.step) || 0));
  else return false;
  return true;
}
