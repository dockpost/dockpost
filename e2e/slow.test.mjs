// Every click must show something at once, however long the server takes. Against the server
// scripts/stalwart-test-server.sh starts, behind a proxy that can hold back or refuse requests;
// skipped unless DOCKPOST_E2E_STALWART is set.
import assert from "node:assert/strict";
import { createServer, request } from "node:http";
import { after, before, test } from "node:test";

import { By, byText, launch, until } from "./app.mjs";

const SERVER = "http://localhost:8080";
const USER = "jane@example.com";
const PASSWORD = process.env.DOCKPOST_STALWART_PASSWORD ?? "dockpost-test";
const skip = !process.env.DOCKPOST_E2E_STALWART && "needs DOCKPOST_E2E_STALWART and the Stalwart test server";
/** How long the slow server takes for each request, and how soon the app has to react: well before any answer. */
const DELAY = 4000;
const SOON = 1500;

const run = Date.now();
const NEW = `Slow new ${run}`;
const OLD = [1, 2, 3].map((n) => `Slow old ${n} ${run}`);

let app;
let driver;
let proxy;
let delay = 0;
let refusing = false;
/** Requests on their way, but for the event stream, which stays open. */
let waiting = 0;

const slow = () => (delay = DELAY);
/** Lets the server answer at once again and waits until nothing is on its way. */
async function settle() {
  delay = 0;
  let quiet = 0;
  await driver.wait(async () => (quiet = waiting ? 0 : quiet + 1) > 5, 30_000, "requests never end");
}

function startProxy() {
  const server = createServer((req, res) => {
    const stream = req.headers.accept?.includes("text/event-stream");
    if (!stream) waiting++;
    res.on("close", () => !stream && waiting--);
    setTimeout(() => {
      if (refusing && req.method !== "GET") return void res.writeHead(403).end();
      const headers = { ...req.headers, host: new URL(SERVER).host, "accept-encoding": "identity" };
      const passed = request(SERVER + req.url, { method: req.method, headers }, (answer) => {
        const here = `http://localhost:${server.address().port}`;
        const location = answer.headers.location?.replace(SERVER, here);
        // The session names the server's own addresses.
        if (!/jmap\/session|well-known\/jmap/.test(req.url)) {
          res.writeHead(answer.statusCode, { ...answer.headers, ...(location && { location }) });
          return void answer.pipe(res);
        }
        let text = "";
        answer.setEncoding("utf8").on("data", (part) => (text += part));
        answer.on("end", () => {
          const { "content-length": _, "transfer-encoding": __, ...rest } = answer.headers;
          res.writeHead(answer.statusCode, { ...rest, ...(location && { location }) }).end(text.replaceAll(SERVER, here));
        });
      });
      passed.on("error", () => res.destroy());
      res.on("close", () => passed.destroy());
      req.pipe(passed);
    }, delay);
  });
  return new Promise((resolve) => server.listen(0, "localhost", () => resolve(server)));
}

const auth = { Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}` };

/** Puts messages into the Inbox, straight on the server. */
async function deliver(messages) {
  const session = await (await fetch(`${SERVER}/.well-known/jmap`, { headers: auth })).json();
  const accountId = session.primaryAccounts["urn:ietf:params:jmap:mail"];
  const call = async (name, args) => {
    const body = JSON.stringify({ using: ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], methodCalls: [[name, { accountId, ...args }, "0"]] });
    const response = await fetch(session.apiUrl, { method: "POST", headers: { ...auth, "Content-Type": "application/json" }, body });
    assert.ok(response.ok, `JMAP answered ${response.status}`);
    return (await response.json()).methodResponses[0][1];
  };
  const inbox = (await call("Mailbox/get", {})).list.find((m) => m.role === "inbox").id;
  const create = messages.map(({ subject, daysAgo = 0 }) => ({
    mailboxIds: { [inbox]: true },
    from: [{ name: "Sam Sender", email: "sam@example.org" }],
    to: [{ email: USER }],
    subject,
    receivedAt: new Date(Date.now() - daysAgo * 86_400_000).toISOString().replace(/\.\d+/, ""),
    textBody: [{ partId: "1", type: "text/plain" }],
    bodyValues: { 1: { value: `Body of ${subject}` } },
  }));
  const { notCreated } = await call("Email/set", { create: Object.fromEntries(create.map((m, i) => [`m${i}`, m])) });
  assert.ok(!notCreated, JSON.stringify(notCreated));
}

async function inView(name, act) {
  await driver.findElement(By.css(`nav.rail button[aria-label="${name}"]`)).click();
  await driver.switchTo().frame(await driver.wait(until.elementLocated(By.css(`iframe[title="${name}"]`)), 10_000));
  try {
    await act();
  } finally {
    await driver.switchTo().defaultContent();
  }
}

const count = async (locator) => (await driver.findElements(locator)).length;
const soon = (condition, message) => driver.wait(condition, SOON, `not at once: ${message}`);
const appears = (locator, message) => soon(until.elementLocated(locator), message);
const goes = (locator, message) => soon(async () => (await count(locator)) === 0, message);
const button = (label) => By.xpath(`//button[normalize-space(.)="${label}"]`);
const row = (subject) => By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]`);
const folder = (name) => By.css(`nav button.folder:has(span[title="${name}"])`);
/** Set, not typed: WebKitWebDriver loses keys after a while. */
const set = (input, value) =>
  driver.executeScript("arguments[0].value = arguments[1]; arguments[0].dispatchEvent(new Event('input', { bubbles: true }))", input, value);

before(async () => {
  if (skip) return;
  await deliver([{ subject: NEW }, ...OLD.map((subject, i) => ({ subject, daysAgo: 50 + i }))]);
  proxy = await startProxy();
  app = await launch();
  driver = app.driver;
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  const form = await driver.wait(until.elementLocated(By.css("dialog form")), 10_000);
  await form.findElement(By.css('input[autocomplete="email"]')).sendKeys(`http://localhost:${proxy.address().port}`);
  await form.findElement(By.css("button.primary")).click();
  await driver.wait(until.elementLocated(By.css("dialog p.found")), 20_000);
  for (const radio of await driver.findElements(By.css('dialog input[type="radio"][value="password"]'))) await radio.click();
  await driver.findElement(By.css('dialog input[autocomplete="username"]')).sendKeys(USER);
  await driver.findElement(By.css('dialog input[type="password"]')).sendKeys(PASSWORD);
  await driver.findElement(By.css("dialog form button.primary")).click();
  await driver.wait(until.elementLocated(By.css("dialog ul.accounts li")), 20_000);
  await driver.findElement(By.css('dialog button[aria-label="Close"]')).click();
  await inView("Mail", async () => {
    await driver.wait(until.elementLocated(folder("Inbox")), 30_000).click();
    await driver.wait(until.elementLocated(row(NEW)), 30_000);
  });
  await settle();
});

after(async () => {
  await app?.close();
  proxy?.closeAllConnections();
  proxy?.close();
});

test("folders and messages open, and are marked and moved, without waiting", { skip }, async () => {
  await inView("Mail", async () => {
    slow();
    await driver.findElement(folder("Drafts")).click();
    await soon(async () => (await driver.findElement(folder("Drafts")).getAttribute("class")).includes("active"), "the folder is marked");
    await driver.findElement(folder("Inbox")).click();
    await appears(row(NEW), "the folder's messages");
    await driver.findElement(row(NEW)).findElement(By.css("button")).click();
    await appears(By.css('article iframe[title="Message body"]'), "a recent message");
    await goes(By.xpath(`//li[contains(., "${NEW}")]//*[contains(@class, "dot")]`), "marked as read");
    await driver.findElement(button("Archive")).click();
    await goes(row(NEW), "archived");
    await settle();
  });
});

test("an answer opens before the original is there, which then comes below what was written", { skip }, async () => {
  await inView("Mail", async () => {
    slow();
    await driver.findElement(row(OLD[0])).findElement(By.css("button")).click();
    await appears(By.css('article [role="status"][aria-label^="Loading"]'), "a sign that an old message loads");
    await driver.findElement(button("Reply")).click();
    const editor = await appears(By.css("form.compose .editor"), "the form");
    await driver.executeScript("document.execCommand('insertText', false, 'Written meanwhile')");
    assert.doesNotMatch(await editor.getText(), /wrote:/, "the server was not slow");
    await driver.wait(async () => /^Written meanwhile\s+On .* Sam Sender wrote:\s*Body of Slow old 1/.test(await editor.getText()), 20_000, "no quote");
    delay = 0;
    await driver.findElement(button("Discard")).click();
    await driver.wait(async () => (await count(By.css("form.compose"))) === 0, 10_000);
    await settle();
  });
});

test("the message after the open one is loaded ahead", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.findElement(row(OLD[1])).findElement(By.css("button")).click();
    await driver.wait(until.elementLocated(By.css('article iframe[title="Message body"]')), 10_000);
    await settle();
    slow();
    assert.equal(await count(By.xpath(`//li[contains(., "${OLD[2]}")]//*[contains(@class, "dot")]`)), 1, "loading ahead marked it as read");
    await driver.findElement(row(OLD[2])).findElement(By.css("button")).click();
    await soon(async () => (await driver.findElement(By.css("article h1")).getText()) === OLD[2] && (await count(By.css('article iframe[title="Message body"]'))) === 1, "the next message");
    await settle();
  });
});

test("an event is saved and deleted at once, comes back with Undo, and a refused one opens again", { skip }, async () => {
  const event = (title) => By.xpath(`//button[contains(@class, "event")][.//strong[normalize-space(.)="${title}"]]`);
  const create = async (title) => {
    await driver.findElement(button("New event")).click();
    await set(await driver.wait(until.elementLocated(By.css("form input.title")), 5_000), title);
    await driver.findElement(By.css('form button[type="submit"]')).click();
  };
  const [title, wrong] = [`Slow event ${run}`, `Refused event ${run}`];
  await inView("Calendar", async () => {
    await driver.wait(until.elementLocated(By.css("aside li")), 20_000);
    slow();
    await create(title);
    await goes(By.css('[role="dialog"]'), "the form closes");
    await appears(event(title), "the new event");
    await driver.wait(async () => (await driver.findElement(event(title)).isEnabled().catch(() => false)), 40_000, "never confirmed");
    await settle();

    slow();
    await driver.executeScript("arguments[0].click()", await driver.findElement(event(title)));
    await driver.wait(until.elementLocated(button("Delete")), 5_000).click();
    await goes(event(title), "the deleted event");
    await driver.findElement(button("Undo")).click();
    await appears(event(title), "the event is back");
    await driver.executeScript("arguments[0].click()", await driver.findElement(event(title)));
    await driver.wait(until.elementLocated(button("Delete")), 5_000).click();
    await settle();
    // Told once Undo is no longer on offer.
    await driver.wait(async () => (await count(button("Undo"))) === 0, 10_000);
    await settle();
    assert.equal(await count(event(title)), 0, "the server did not delete it");

    refusing = true;
    try {
      await create(wrong);
      await driver.wait(until.elementLocated(By.css('form [role="alert"]')), 20_000, "the refusal does not show");
    } finally {
      refusing = false;
    }
    assert.equal(await driver.findElement(By.css("form input.title")).getAttribute("value"), wrong);
    assert.equal(await count(event(wrong)), 0);
    await driver.findElement(button("Cancel")).click();
  });
});

test("a task is added and deleted at once", { skip }, async () => {
  const title = `Slow task ${run}`;
  const task = By.xpath(`//li[.//button[contains(@class, "title")][contains(., "${title}")]]`);
  await inView("Tasks", async () => {
    await driver.wait(until.elementLocated(By.xpath(`//aside//button[.//span[contains(., "${USER}")]]`)), 30_000).click();
    slow();
    await set(await driver.findElement(By.css("form.add input")), title);
    await driver.executeScript("document.querySelector('form.add').requestSubmit()");
    await appears(task, "the new task");
    await settle();
    await driver.wait(async () => (await driver.findElement(task).getAttribute("aria-busy")) !== "true", 20_000);
    slow();
    await driver.findElement(task).findElement(By.css("button.title")).click();
    await driver.wait(until.elementLocated(button("Delete")), 5_000).click();
    await goes(task, "the deleted task");
    await settle();
    await byText(driver, "Task deleted");
    assert.equal(await count(task), 0);
  });
});
