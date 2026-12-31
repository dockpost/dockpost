// Starts the app under tauri-driver with a profile of its own and hands back a WebDriver
// session; scripts/e2e.sh sets up the display, D-Bus and keyring around it.
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

import { Builder, By, until } from "selenium-webdriver";

export { By, until };

const app = process.env.DOCKPOST_E2E_APP;
export const fixtures = process.env.DOCKPOST_E2E_FIXTURES ?? "";

/** A TCP port no one listens on right now. */
function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

/** A fresh app: empty data and settings, nothing installed, no accounts; its first-run setup skipped unless `setup` is set. */
export async function launch({ setup = false } = {}) {
  if (!app) throw new Error("run the end-to-end tests through scripts/e2e.sh");
  const profile = mkdtempSync(join(tmpdir(), "dockpost-e2e-"));
  // Free ports, not the defaults: a driver left over from another run would take the
  // session and start the app outside this test session, on the user's desktop.
  const [port, nativePort] = [await freePort(), await freePort()];
  const driver = spawn("tauri-driver", ["--port", String(port), "--native-port", String(nativePort)], {
    env: {
      ...process.env,
      XDG_DATA_HOME: join(profile, "data"),
      XDG_CONFIG_HOME: join(profile, "config"),
      XDG_CACHE_HOME: join(profile, "cache"),
    },
    stdio: ["ignore", "inherit", "inherit"],
    // A group of its own, so close() ends WebKitWebDriver and the app with it: a survivor
    // holds the inherited output open, and CI waits for that after the tests are done.
    detached: true,
  });
  const stop = () => {
    try {
      process.kill(-driver.pid, "SIGKILL");
    } catch {}
  };
  let session;
  const deadline = Date.now() + 30_000;
  while (!session) {
    // An app that fails to start leaves the request hanging, so each attempt is bounded.
    const attempt = new Builder()
      .usingServer(`http://127.0.0.1:${port}/`)
      .withCapabilities({ browserName: "wry", "tauri:options": { application: app } })
      .build();
    let timer;
    const timeout = new Promise((_, reject) => (timer = setTimeout(() => reject(new Error("the app did not start")), 60_000)));
    try {
      session = await Promise.race([attempt, timeout]);
    } catch (error) {
      if (Date.now() > deadline) {
        stop();
        throw error;
      }
      await new Promise((resolve) => setTimeout(resolve, 300));
    } finally {
      // Left running, it would keep the test file from ending.
      clearTimeout(timer);
    }
  }
  // A view may draw an element anew while a condition reads it: that is "not yet", not a failure.
  const wait = session.wait.bind(session);
  const steady = (condition) => async (driver) => {
    try {
      return await condition(driver);
    } catch (e) {
      if (e.name === "StaleElementReferenceError") return false;
      throw e;
    }
  };
  session.wait = (condition, ...rest) => wait(typeof condition === "function" ? steady(condition) : condition, ...rest);
  try {
    await session.wait(until.elementLocated(By.css("nav.rail")), 20_000);
    if (!setup) {
      const skip = await session.wait(until.elementLocated(By.css("dialog.setup[open] button.skip")), 10_000);
      await skip.click();
      await session.wait(async () => !(await session.findElements(By.css("dialog.setup[open]"))).length, 5_000);
    }
  } catch (error) {
    await session.quit().catch(() => {});
    stop();
    throw error;
  }
  return {
    driver: session,
    async close() {
      await session.quit().catch(() => {});
      stop();
      // WebKit may still be writing its cache; a failed cleanup must not fail the after hook, which would leave its server open.
      try {
        rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
      } catch {}
    },
  };
}

const DESKTOP = join(import.meta.dirname, "desktop.py");

/** Shows the session's notifications: `shown` holds them, `click` clicks one. */
export async function notifications() {
  const daemon = spawn("python3", [DESKTOP, "notifications"], { stdio: ["pipe", "pipe", "inherit"] });
  const shown = [];
  const lines = createInterface({ input: daemon.stdout });
  await new Promise((resolve, reject) => {
    daemon.once("exit", () => reject(new Error("no notifications: is python3-gi installed?")));
    lines.once("line", resolve);
  });
  lines.on("line", (line) => shown.push(JSON.parse(line)));
  return { shown, click: ({ id }) => daemon.stdin.write(`${id}\n`), stop: () => daemon.kill() };
}

/** Closes the window with this title the way its close button does. */
export const closeWindow = (title) => execFileSync("python3", [DESKTOP, "close", title]);

/** Presses Escape in a window outside its page, which is all WebDriver reaches. */
export const pressEscape = (title) => execFileSync("python3", [DESKTOP, "escape", title]);

/** The app's icon in a Linux panel: its title, size and pixels; with "click", a left click on it. */
export const panel = (...action) => {
  const answer = execFileSync("python3", [DESKTOP, "panel", ...action], { encoding: "utf8" });
  return answer ? JSON.parse(answer) : null;
};

/** The element whose text contains `text`, once it shows. */
export function byText(driver, text, timeout = 10_000) {
  const literal = text.includes("'") ? `"${text}"` : `'${text}'`;
  return driver.wait(until.elementLocated(By.xpath(`//*[contains(normalize-space(.), ${literal}) and not(*[contains(normalize-space(.), ${literal})])]`)), timeout);
}
