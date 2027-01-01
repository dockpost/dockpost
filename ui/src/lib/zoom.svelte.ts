import { invoke } from "@tauri-apps/api/core";

const KEY = "dockpost.zoom";
export const LEVELS = [0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2] as const;

const load = (): number => LEVELS.find((level) => String(level) === localStorage.getItem(KEY)) ?? 1;

/** The size of everything in the window, 1 being the design's own. */
export const zoom = $state({ level: load(), changing: false });

const drawn = () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
let changes = 0;

/** Every view has a box while the size changes; see App.svelte. */
async function apply(): Promise<void> {
  const mine = ++changes;
  zoom.changing = true;
  await drawn();
  await invoke("set_zoom", { factor: zoom.level }).catch(() => {});
  await drawn();
  if (mine === changes) zoom.changing = false;
}

export function setZoom(level: number): void {
  zoom.level = level;
  localStorage.setItem(KEY, String(level));
  void apply();
}

/** The level one step up or down from another, or the normal one for 0. */
export function stepped(level: number, step: number): number {
  if (!step) return 1;
  const at = LEVELS.findIndex((l) => l === level) + Math.sign(step);
  return LEVELS[Math.min(LEVELS.length - 1, Math.max(0, at))]!;
}

/** Takes over the stored level: at the start, and when another window changed it. */
export function followZoom(): void {
  zoom.level = load();
  if (zoom.level !== 1) void apply();
  window.addEventListener("storage", (event) => {
    if (event.key !== KEY) return;
    zoom.level = load();
    void apply();
  });
}
