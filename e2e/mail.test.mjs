// Against the server scripts/stalwart-test-server.sh starts; skipped unless DOCKPOST_E2E_STALWART is set.
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { after, before, test } from "node:test";

import { Key, Origin } from "selenium-webdriver";

import { By, closeWindow, launch, notifications, panel, pressEscape, until } from "./app.mjs";

const SERVER = "http://localhost:8080";
const USER = "jane@example.com";
const PASSWORD = process.env.DOCKPOST_STALWART_PASSWORD ?? "dockpost-test";
const SUBJECT = `Planning meeting ${Date.now()}`;
const TASK = `Water the plants ${Date.now()}`;
const PICKED = ["Übersicht.txt", "draft notes.txt"];
/** Where the stand-in for the system's "open this file" notes what it was given. */
const OPENED = join(process.env.HOME, "opened.txt");
const skip = !process.env.DOCKPOST_E2E_STALWART && "needs DOCKPOST_E2E_STALWART and the Stalwart test server";

let app;
let driver;
let desktop;

let known;
/** The test account's JMAP session, asked for once: the server limits requests per minute. */
const jmapSession = (headers) => (known ??= fetch(`${SERVER}/.well-known/jmap`, { headers }).then((r) => r.json()));

/** One JMAP request as the test account. */
async function jmap(calls, capabilities = ["mail"]) {
  const auth = { Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}` };
  const session = await jmapSession(auth);
  const account = session.primaryAccounts["urn:ietf:params:jmap:mail"];
  const response = await fetch(session.apiUrl, {
    method: "POST",
    headers: { ...auth, "Content-Type": "application/json" },
    body: JSON.stringify({
      using: ["core", ...capabilities].map((name) => `urn:ietf:params:jmap:${name}`),
      methodCalls: calls.map(([name, args], i) => [name, { accountId: account, ...args }, String(i)]),
    }),
  });
  if (response.status === 429) {
    // The app and other tests use up the same account's requests; the server says when there are more.
    await new Promise((resolve) => setTimeout(resolve, (Number(response.headers.get("retry-after")) + 1) * 1000));
    return jmap(calls, capabilities);
  }
  assert.ok(response.ok, `JMAP answered ${response.status}`);
  return (await response.json()).methodResponses.map(([, result]) => result);
}

/** The account's tasks as its CalDAV calendar keeps them: title, and whether done. */
async function serverTasks() {
  const response = await fetch(`${SERVER}/dav/cal/${encodeURIComponent(USER)}/default/`, {
    method: "REPORT",
    headers: {
      Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}`,
      Depth: "1",
      "Content-Type": "application/xml",
    },
    body: `<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-data/></d:prop>
      <c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VTODO"/></c:comp-filter></c:filter></c:calendar-query>`,
  });
  const text = (await response.text()).replace(/\r?\n[ \t]/g, "");
  return [...text.matchAll(/BEGIN:VTODO([\s\S]*?)END:VTODO/g)].map(([, todo]) => ({
    title: /^SUMMARY:(.*)$/m.exec(todo)?.[1].trim(),
    done: /^STATUS:COMPLETED/m.test(todo),
  }));
}

/** Opens the message's "More" menu and picks the item with this label. */
async function more(label) {
  await waitFor(async () => (await driver.findElements(By.css("article #more"))).length > 0);
  await driver.findElement(By.css("article #more")).click();
  await pickItem(label);
}

const pickItem = (label) => driver.wait(until.elementLocated(By.css(`[role="menu"] button[aria-label="${label}"]`)), 5_000, `no ${label} in the menu`).click();

const folder = (name) => By.xpath(`//nav//button[contains(@class, "folder")][.//span[@title="${name}"]]`);
const row = (subject) => By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]`);
const toolbar = (label) => By.xpath(`//article//button[normalize-space(.)="${label}"]`);

/** Notes from now on whether `text` shows, however briefly; `shown` tells. */
const watchFor = (text) =>
  driver.executeScript(
    `const text = arguments[0], look = () => { window.shownBriefly ||= document.body.innerText.includes(text); };
     window.shownBriefly = false;
     window.watching?.disconnect();
     window.watching = new MutationObserver(look);
     window.watching.observe(document.body, { childList: true, subtree: true, characterData: true });`,
    text,
  );
const shown = () => driver.executeScript("window.watching.disconnect(); return window.shownBriefly");

/** Runs `act` on an element and tells whether `selector` is there before any answer could be. */
const atOnce = (element, act, selector) =>
  driver.executeAsyncScript(
    `const [element, selector, done] = arguments; element.${act}(); queueMicrotask(() => done(document.querySelector(selector) !== null));`,
    element,
    selector,
  );

/** Opens the message with `subject` in the open folder. */
async function openMessage(subject) {
  // The row of the folder before may still be there and go away before the click.
  const click = () => driver.findElement(row(subject)).findElement(By.css("button")).click();
  await waitFor(() => click().then(() => true, () => false), 30_000);
  await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === subject);
}

/** The role of each folder the message with `subject` is in on the server; none once it is gone. */
async function rolesOf(subject) {
  const [{ list: boxes }, , { list }] = await jmap([
    ["Mailbox/get", { properties: ["role"] }],
    ["Email/query", { filter: { subject } }],
    ["Email/get", { "#ids": { resultOf: "1", name: "Email/query", path: "/ids" }, properties: ["mailboxIds"] }],
  ]);
  return list.flatMap((email) => Object.keys(email.mailboxIds).map((id) => boxes.find((b) => b.id === id)?.role)).join();
}

const reaches = (subject, roles) => waitFor(async () => (await rolesOf(subject)) === roles, 15_000);

/** The name of the folder with `role` on the server. */
async function folderName(role) {
  const [{ list }] = await jmap([["Mailbox/get", { properties: ["name", "role"] }]]);
  return list.find((m) => m.role === role).name;
}

/** Waits until the server keeps the task titled `title` in the state `done`. */
async function onServer(title, done) {
  await driver.wait(async () => (await serverTasks()).some((t) => t.title === title && t.done === done), 15_000, `${title} not on the server`);
}

/** Puts a message into the Inbox, and makes sure an Archive folder exists. */
async function seed() {
  const [{ list }] = await jmap([["Mailbox/get", {}]]);
  const inbox = list.find((m) => m.role === "inbox").id;
  if (!list.some((m) => m.role === "archive")) {
    await jmap([["Mailbox/set", { create: { a: { name: "Archive", role: "archive" } } }]]);
  }
  const [created] = await jmap([
    [
      "Email/set",
      {
        create: {
          m: {
            mailboxIds: { [inbox]: true },
            from: [{ name: "Alex Example", email: "alex@example.com" }],
            to: [{ email: USER }],
            subject: SUBJECT,
            textBody: [{ partId: "1", type: "text/plain" }],
            bodyValues: { 1: { value: "Shall we meet on Thursday?" } },
          },
        },
      },
    ],
  ]);
  assert.ok(created.created?.m, JSON.stringify(created));
}

const OLD = "Old letters";
const OLD_COUNT = 620;
const HIDDEN = "Quittenmarmelade";

/** A folder of old messages, more than one round of a first sync brings; the oldest says HIDDEN far down. */
async function seedOld() {
  const [{ list }] = await jmap([["Mailbox/get", {}]]);
  if (list.some((m) => m.name === OLD)) return;
  const [{ created }] = await jmap([["Mailbox/set", { create: { old: { name: OLD } } }]]);
  const letter = (n) => ({
    mailboxIds: { [created.old.id]: true },
    keywords: { $seen: true },
    from: [{ name: "Pen Pal", email: "pal@example.org" }],
    to: [{ email: USER }],
    subject: `Old letter ${n}`,
    receivedAt: new Date(Date.UTC(2020, 0, 1) + n * 3_600_000).toISOString().replace(".000", ""),
    textBody: [{ partId: "1", type: "text/plain" }],
    bodyValues: { 1: { value: n === 1 ? `${"All is well here. ".repeat(40)}${HIDDEN}` : `Letter ${n}` } },
  });
  for (let from = 1; from <= OLD_COUNT; from += 100) {
    const batch = Array.from({ length: Math.min(100, OLD_COUNT + 1 - from) }, (_, i) => [`m${i}`, letter(from + i)]);
    const [set] = await jmap([["Email/set", { create: Object.fromEntries(batch) }]]);
    assert.equal(Object.keys(set.created ?? {}).length, batch.length, JSON.stringify(set.notCreated));
  }
}

/** Runs `body` inside the view titled `title`, then returns to the shell. */
async function inView(title, body) {
  await driver.findElement(By.css(`nav.rail button[aria-label="${title}"]`)).click();
  const frame = await driver.wait(until.elementLocated(By.css(`iframe[title="${title}"]`)), 10_000);
  await driver.switchTo().frame(frame);
  try {
    return await body();
  } finally {
    await driver.switchTo().defaultContent();
  }
}

/** For looking at: a picture of the window, if SHOTS names a folder for it. */
async function snap(name) {
  if (process.env.SHOTS) writeFileSync(join(process.env.SHOTS, `${name}.png`), await driver.takeScreenshot(), "base64");
}

/** Puts the pointer on what `locator` finds, which a sync may draw anew just then. */
const hoverOver = (locator) => waitFor(async () => driver.actions().move({ origin: await driver.findElement(locator) }).perform().then(() => true, () => false));

/** Starts a new message, once the form a test before discarded has closed. */
async function newMessage() {
  await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
  await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
}

/** Waits for `condition`; a timeout reports what the page shows instead. */
async function waitFor(condition, timeout = 10_000) {
  await driver.wait(condition, timeout).catch(async (error) => {
    const shown = await driver.executeScript("return document.body.textContent.replace(/\\s+/g, ' ')");
    throw new Error(`${error.name}: ${error.message}: ${shown}`);
  });
}

/** Waits for another window; a timeout reports what the mail view and the shell show instead. */
async function secondWindow(missing) {
  const count = async () => (await driver.getAllWindowHandles()).length;
  await driver.wait(async () => (await count()) === 2, 10_000).catch(async () => {
    const open = () => driver.executeScript("return [...document.querySelectorAll('dialog, [role=alert], [role=menu], [role=status]')].filter((e) => e.checkVisibility()).map((e) => e.textContent.replace(/\\s+/g, ' ').slice(0, 200)).join(' | ')");
    await driver.switchTo().defaultContent();
    const shell = await open();
    await driver.switchTo().frame(await driver.findElement(By.css('iframe[title="Mail"]')));
    const mail = await open();
    await driver.switchTo().defaultContent();
    throw new Error(`${missing}: ${await count()} windows; shell: ${shell}; mail: ${mail}`);
  });
}

/** The roles of the folders the seeded message is in, as the server sees them. */
async function foldersOfSeeded() {
  const [{ list: boxes }, , { list: [email] }] = await jmap([
    ["Mailbox/get", { properties: ["role"] }],
    ["Email/query", { filter: { subject: SUBJECT } }],
    ["Email/get", { "#ids": { resultOf: "1", name: "Email/query", path: "/ids" }, properties: ["mailboxIds"] }],
  ]);
  return Object.keys(email.mailboxIds).map((id) => boxes.find((b) => b.id === id)?.role);
}

const listed = () => driver.findElements(By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${SUBJECT}")]`));

/** Whether the server keeps the seeded message as read. */
async function seenOfSeeded() {
  const [, { list: [email] }] = await jmap([
    ["Email/query", { filter: { subject: SUBJECT } }],
    ["Email/get", { "#ids": { resultOf: "0", name: "Email/query", path: "/ids" }, properties: ["keywords"] }],
  ]);
  return Boolean(email.keywords?.$seen);
}

/** Uploads a file's content as a blob and returns its ID. */
async function upload(content, type = "text/plain") {
  const auth = { Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}` };
  const session = await jmapSession(auth);
  const account = session.primaryAccounts["urn:ietf:params:jmap:mail"];
  const response = await fetch(session.uploadUrl.replace("{accountId}", account), {
    method: "POST",
    headers: { ...auth, "Content-Type": type },
    body: content,
  });
  return (await response.json()).blobId;
}

/** Puts a message from someone else into the Inbox, with a text or an HTML body. */
async function deliver({ subject, text, html, attachment, logo, keywords, bcc, to = [{ email: USER }], cc, headers, receivedAt, from = { name: "Sam Sender", email: "sam@example.org" }, role = "inbox" }) {
  const [{ list }] = await jmap([["Mailbox/get", {}]]);
  const mailbox = list.find((m) => m.role === role).id;
  const type = html ? "text/html" : "text/plain";
  const [created] = await jmap([
    [
      "Email/set",
      {
        create: {
          m: {
            mailboxIds: { [mailbox]: true },
            from: [from],
            to,
            ...(cc && { cc }),
            ...(bcc && { bcc }),
            ...(keywords && { keywords }),
            ...(receivedAt && { receivedAt }),
            ...headers,
            subject,
            [html ? "htmlBody" : "textBody"]: [{ partId: "1", type }],
            bodyValues: { 1: { value: html ?? text } },
            ...(attachment && {
              attachments: [{ blobId: await upload(attachment.text, attachment.type), type: attachment.type ?? "text/plain", name: attachment.name, disposition: "attachment" }],
            }),
            ...(logo && {
              attachments: [{ blobId: await upload(logo, "image/png"), type: "image/png", name: "logo.png", cid: "logo@example.com", disposition: "inline" }],
            }),
          },
        },
      },
    ],
  ]);
  assert.ok(created.created?.m, JSON.stringify(created));
}

/** Finds the message with `subject` once it is out: a draft is not. */
const sentWith = (subject) => ({ operator: "AND", conditions: [{ subject }, { notKeyword: "$draft" }] });

/** Fills in a field. Set, not typed: WebKitWebDriver loses Shift after a while, and with it capitals and the @. */
const set = (input, value) =>
  driver.executeScript("arguments[0].value = arguments[1]; arguments[0].dispatchEvent(new Event('input', { bubbles: true }))", input, value);

/** Addresses the message in `form` to the test account. */
async function address(form, subject) {
  for (const [label, value] of [["To", USER], ["Subject", subject]]) {
    const input = await form.findElement(By.xpath(`.//label[span[normalize-space(.)="${label}"]]//input`));
    await set(input, value);
  }
}

/** The HTML and text bodies of the sent message with `subject`, or null while there is none. */
async function sentBodies(subject) {
  const [, { list }] = await jmap([
    ["Email/query", { filter: sentWith(subject) }],
    ["Email/get", {
      "#ids": { resultOf: "0", name: "Email/query", path: "/ids" },
      properties: ["htmlBody", "textBody", "bodyValues"],
      fetchHTMLBodyValues: true,
      fetchTextBodyValues: true,
    }],
  ]);
  const email = list[0];
  if (!email) return null;
  const value = (parts, type) => email.bodyValues[parts.find((p) => p.type === type)?.partId]?.value ?? "";
  return { html: value(email.htmlBody, "text/html"), text: value(email.textBody, "text/plain") };
}

before(async () => {
  if (skip) return;
  await seed();
  await seedOld();
  // What the file dialog would return.
  process.env.DOCKPOST_SKIP_PRINT_DIALOG = "1";
  process.env.DOCKPOST_PICK_FILES = PICKED.map((name) => join(process.env.HOME, name)).join(":");
  for (const name of PICKED) writeFileSync(join(process.env.HOME, name), `content of ${name}`);
  // Notes what would open, instead of starting a program for it.
  const bin = mkdtempSync(join(process.env.HOME, "bin-"));
  writeFileSync(join(bin, "xdg-open"), `#!/bin/sh\nprintf '%s\\n' "$1" >> "${OPENED}"\n`, { mode: 0o755 });
  process.env.PATH = `${bin}:${process.env.PATH}`;
  desktop = await notifications();
  app = await launch();
  driver = app.driver;
});

after(async () => {
  await app?.close();
  desktop?.stop();
});

test("an account added through the dialog shows its Inbox", { skip }, async () => {
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  const form = await driver.wait(until.elementLocated(By.css("dialog form")), 10_000);
  await form.findElement(By.css('input[autocomplete="email"]')).sendKeys(SERVER);
  await form.findElement(By.css("button.primary")).click();
  await waitFor(until.elementLocated(By.css("dialog p.found")), 20_000);
  // Stalwart offers a browser sign-in too; the test signs in with the password.
  for (const radio of await driver.findElements(By.css('dialog input[type="radio"][value="password"]'))) await radio.click();
  const username = await driver.findElement(By.css('dialog input[autocomplete="username"]'));
  await username.sendKeys(USER);
  await driver.findElement(By.css('dialog input[type="password"]')).sendKeys(PASSWORD);
  await driver.findElement(By.css("dialog form button.primary")).click();
  await driver.wait(until.elementLocated(By.css("dialog ul.accounts li")), 20_000);
  await driver.findElement(By.css('dialog button[aria-label="Close"]')).click();
  // The seeded message is unread, so the Mail icon counts it.
  await driver.wait(until.elementLocated(By.css('nav.rail button[aria-label="Mail"] .badge')), 30_000, "no unread badge");
});

test("the seeded message opens", { skip }, async () => {
  await inView("Mail", async () => {
    const inbox = By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Inbox"]]');
    await driver.wait(until.elementLocated(inbox), 30_000);
    await driver.findElement(inbox).click();
    await waitFor(async () => (await listed()).length === 1, 30_000);
    await (await listed())[0].findElement(By.css("button")).click();
    const heading = await driver.wait(until.elementLocated(By.css("article h1")), 10_000);
    assert.equal(await heading.getText(), SUBJECT);
  });
});

test("archiving moves it to the Archive, and Undo brings it back", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//article//button[normalize-space(.)="Archive"]')).click();
    // The list catches up only later, so the toast and the server tell.
    const undo = await driver.wait(until.elementLocated(By.xpath('//button[normalize-space(.)="Undo"]')), 10_000, "no Undo");
    await driver.wait(async () => (await foldersOfSeeded()).join() === "archive", 10_000, "not archived on the server");
    await undo.click();
    await waitFor(async () => (await foldersOfSeeded()).join() === "inbox");
    // The reader re-renders as the message comes back: a missing or stale heading means "not yet".
    await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === SUBJECT);
  });
});

test("the More menu stays where it opened, also with entries too long for the space beside it", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.wait(until.elementLocated(By.css("article #more")), 10_000);
    const places = await driver.executeAsyncScript(`const done = arguments[0], seen = new Set();
      document.documentElement.style.letterSpacing = "3px";
      const look = () => { const last = [...document.querySelectorAll('[role="menu"] button')].at(-1); if (last) seen.add(Math.round(last.getBoundingClientRect().top)); };
      new MutationObserver(look).observe(document.body, { childList: true, subtree: true });
      document.getElementById("more").click();
      let frames = 10;
      const next = () => { look(); if (frames--) requestAnimationFrame(next); else { document.documentElement.style.letterSpacing = ""; done([...seen]); } };
      requestAnimationFrame(next);`);
    await driver.actions().sendKeys(Key.ESCAPE).perform();
    assert.equal(places.length, 1, `the last entry moved: ${places}`);
  });
});

test("New window shows the message alone in a window of its own", { skip }, async () => {
  const main = await driver.getWindowHandle();
  await inView("Mail", async () => {
    await more("New window");
  });
  await secondWindow("no second window");
  const opened = (await driver.getAllWindowHandles()).find((h) => h !== main);
  await driver.switchTo().window(opened);
  try {
    const frame = await driver.wait(until.elementLocated(By.css('iframe[title="Mail"]')), 10_000);
    assert.equal((await driver.findElements(By.css("nav.rail"))).length, 0, "the window shows the shell's rail");
    await driver.switchTo().frame(frame);
    const heading = await driver.wait(until.elementLocated(By.css("article h1")), 10_000);
    assert.equal(await heading.getText(), SUBJECT);
    await driver.wait(until.elementLocated(By.css('iframe[title="Message body"]')), 10_000, "no message body");
    assert.equal((await driver.findElements(By.css('section[aria-label="Messages"]'))).length, 0, "the window shows the list");
  } finally {
    await driver.close();
    await driver.switchTo().window(main);
  }
});

test("a message in its own window can be answered: the main window takes over", { skip }, async () => {
  const main = await driver.getWindowHandle();
  await inView("Mail", () => more("New window"));
  await secondWindow("no second window");
  await driver.switchTo().window((await driver.getAllWindowHandles()).find((h) => h !== main));
  await driver.switchTo().frame(await driver.wait(until.elementLocated(By.css('iframe[title="Mail"]')), 10_000));
  await driver.wait(until.elementLocated(By.css('iframe[title="Message body"]')), 10_000, "no message body");
  await snap("message-window");
  await driver.findElement(toolbar("Reply")).click();
  await driver.switchTo().window(main);
  await driver.wait(async () => (await driver.getAllWindowHandles()).length === 1, 10_000, "the window stayed");
  await inView("Mail", async () => {
    await reopened(`Re: ${SUBJECT}`);
    await driver.findElement(inForm("Discard")).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
  });
});

test("the source of a message shows, and can be saved as a file", { skip }, async () => {
  await inView("Mail", async () => {
    await openMessage(SUBJECT);
    await more("Show source");
    const source = await driver.wait(until.elementLocated(By.css("dialog[open] pre")), 10_000, "no source");
    assert.match(await source.getText(), new RegExp(`^Subject: ${SUBJECT}`, "m"));
    await snap("source");
    await driver.findElement(By.xpath('//dialog//button[normalize-space(.)="Save as file"]')).click();
    // Not by its visible text: it has none while it fades in.
    await driver.wait(until.elementLocated(By.xpath('//*[@role="status"][contains(., "Saved to Downloads as") and contains(., ".eml")]')), 10_000, "not saved");
  });
});

test("without a mouse: F6 reaches the list, keys act on the framed message, and Ctrl+Z works after the notice", { skip }, async () => {
  const subject = `Framed ${Date.now()}`;
  await deliver({ subject, text: "Hello", receivedAt: `${new Date(Date.now() + 1_800_000).toISOString().slice(0, 19)}Z` });
  const framed = () => driver.executeScript("return document.activeElement.closest('li')?.innerText ?? ''");
  const press = (...keys) => driver.actions().sendKeys(...keys).perform();
  await inView("Mail", async () => {
    await driver.findElement(folder("Archive")).click();
    await driver.findElement(folder("Inbox")).click();
    await waitFor(until.elementLocated(row(subject)), 30_000);
    assert.equal((await driver.findElements(By.css('section[aria-label="Messages"] li button[tabindex="0"]'))).length, 1, "the list is more than one stop");
    await press(Key.F6);
    await waitFor(async () => (await framed()).includes(subject));
    await snap("framed");
    await press("e");
    await reaches(subject, "archive");
    await waitFor(async () => (await driver.findElements(By.xpath('//button[normalize-space(.)="Undo"]'))).length === 0, 10_000);
    await driver.actions().keyDown(Key.CONTROL).sendKeys("z").keyUp(Key.CONTROL).perform();
    // Back at once: the server hears of it later.
    await driver.wait(until.elementLocated(row(subject)), 3_000, "not back in the list");
    await reaches(subject, "inbox");

    await openMessage(subject);
    await more("Move to folder …");
    await press("j", "u");
    assert.equal(await driver.executeScript("return document.activeElement.innerText.trim()"), "Junk Mail");
    await snap("menu-typed");
    await press(Key.ENTER);
    await reaches(subject, "junk");
    await openMessage(SUBJECT);
  });
});

test("at twice the size everything still fits the window's width", { skip }, async () => {
  const press = (key) => driver.actions().keyDown(Key.CONTROL).sendKeys(key).keyUp(Key.CONTROL).perform();
  // WebDriver aims beside things in a page drawn larger, so the page clicks itself.
  const click = (css) => driver.executeScript("document.querySelector(arguments[0]).click()", css);
  const width = () => driver.executeScript("return innerWidth");
  const normal = await width();
  const fits = async (name) => {
    const [content, room] = await driver.executeScript("return [document.documentElement.scrollWidth, innerWidth]");
    assert.ok(content <= room + 1, `${name} is ${content} wide in ${room}`);
  };
  await driver.findElement(By.css("header.top-bar .brand")).click();
  for (let i = 0; i < 8; i++) await press("+");
  try {
    await driver.wait(async () => (await width()) <= normal / 2 + 2, 5_000, "not twice the size");
    await fits("the window");
    for (const title of ["Calendar", "Tasks", "Mail"]) {
      await click(`nav.rail button[aria-label="${title}"]`);
      await driver.switchTo().frame(await driver.findElement(By.css(`iframe[title="${title}"]`)));
      await fits(title);
      await driver.switchTo().defaultContent();
      await snap(`large-${title}`);
    }
    for (const name of ["Settings", "Accounts"]) {
      await click(`button[aria-label="${name}"]`);
      await driver.wait(until.elementLocated(By.css("dialog[open]")), 5_000);
      await snap(`large-${name}`);
      await click('dialog[open] button[aria-label="Close"]');
    }
  } finally {
    await driver.switchTo().defaultContent();
    await press("0");
  }
  await driver.wait(async () => (await width()) === normal, 5_000, "the size did not come back");
});

test("the top bar's search finds the message and opens it in the mail view", { skip }, async () => {
  // Away from the message first, so opening it is the search's doing.
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Archive"]]')).click();
    await waitFor(async () => (await driver.findElements(By.css("article h1"))).length === 0);
  });
  await driver.findElement(By.css('nav.rail button[aria-label="Tasks"]')).click();
  const search = await driver.findElement(By.css('header.top-bar input[role="combobox"]'));
  await search.click();
  await watchFor("Nothing found");
  await search.sendKeys(SUBJECT);
  const hit = By.xpath(`//ul[@id="command-results"]//li[@role="option"][contains(., "${SUBJECT}")]`);
  await driver.wait(until.elementLocated(hit), 10_000, "no search result");
  assert.equal(await shown(), false, "said that nothing was found while still searching");
  await driver.findElement(hit).click();
  await inView("Mail", async () => {
    await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === SUBJECT);
  });
});

test("a filter narrows the search down, by typing or by a click", { skip }, async () => {
  const search = await driver.findElement(By.css('header.top-bar input[role="combobox"]'));
  const hit = By.xpath(`//ul[@id="command-results"]//li[@role="option"][contains(., "${SUBJECT}")]`);
  await search.click();
  await driver.findElement(By.xpath('//div[contains(@class, "filters")]//button[normalize-space(.)="Subject"]')).click();
  await search.sendKeys(`"${SUBJECT}"`);
  await driver.wait(until.elementLocated(hit), 10_000, "not found by its subject");
  await snap("search-filters");
  await search.sendKeys(" from:nobody");
  await driver.wait(async () => (await driver.findElements(hit)).length === 0, 10_000, "found from someone else");
  await search.sendKeys(Key.ESCAPE);
});

test("a view in front takes the keys, and F6 moves between the parts of the window", { skip }, async () => {
  const focused = () => driver.executeScript("const e = document.activeElement; return e.title || e.getAttribute('role') || e.tagName");
  await driver.findElement(By.css('nav.rail button[aria-label="Tasks"]')).click();
  await driver.wait(async () => (await focused()) === "Tasks", 5_000, "the view did not take the focus");
  assert.equal(await driver.executeScript("return document.activeElement.tagName"), "IFRAME");
  await driver.findElement(By.css('header.top-bar input[role="combobox"]')).click();
  await driver.actions().sendKeys(Key.F6).perform();
  await driver.wait(async () => (await driver.executeScript("return document.activeElement.tagName")) === "IFRAME", 5_000, "F6 did not leave the search");
});

test("Create event hands the message to the calendar, and the saved event shows in the week", { skip }, async () => {
  await inView("Mail", async () => {
    await more("Create event");
  });
  const frame = await driver.findElement(By.css('iframe[title="Calendar"]'));
  await driver.wait(until.elementIsVisible(frame), 10_000, "calendar not shown");
  await driver.switchTo().frame(frame);
  try {
    const title = await driver.wait(until.elementLocated(By.css("form input.title")), 10_000, "no event form");
    await driver.wait(async () => (await title.getProperty("value")) === SUBJECT, 10_000, "title not prefilled");
    await driver.findElement(By.css('form button[type="submit"]')).click();
    await waitFor(until.elementLocated(By.xpath(`//*[contains(@class, "event")]//strong[normalize-space(.)="${SUBJECT}"]`)));
  } finally {
    await driver.switchTo().defaultContent();
  }
  await snap("way-back");
  await driver.findElement(By.xpath('//main//button[contains(., "Back to Mail")]')).click();
  await driver.wait(until.elementIsVisible(await driver.findElement(By.css('iframe[title="Mail"]'))), 5_000, "not back at the message");
  assert.equal((await driver.findElements(By.xpath('//main//button[contains(., "Back to Mail")]'))).length, 0);
});

test("an event started from the search has the focus in its form", { skip }, async () => {
  const search = await driver.findElement(By.css('header.top-bar input[role="combobox"]'));
  await search.click();
  await search.sendKeys("new event", Key.ENTER);
  await inView("Calendar", async () => {
    await driver.wait(until.elementLocated(By.css("dialog[open] input.title")), 5_000, "no event form");
  });
  // Where the keys go, asked without a click in between.
  await driver.wait(async () => (await driver.executeScript("return document.activeElement.title")) === "Calendar", 5_000, "the search kept the focus");
  await driver.actions().sendKeys("Lunch").perform();
  await inView("Calendar", async () => {
    assert.equal(await driver.findElement(By.css("dialog[open] input.title")).getProperty("value"), "Lunch");
    await driver.actions().sendKeys(Key.ESCAPE).perform();
    await waitFor(async () => (await driver.findElements(By.css("dialog[open]"))).length === 0);
  });
});

test("a task made from a message takes the day it names and says which list it goes to", { skip }, async () => {
  const subject = `Pay by March 5, 2030 ${Date.now()}`;
  await deliver({ subject, text: "Thanks" });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await more("Create task");
  });
  await inView("Tasks", async () => {
    const due = await driver.wait(until.elementLocated(By.css('form.edit input[aria-label="Due"]')), 10_000, "no form");
    await driver.wait(async () => /3\/5\/2030/.test(await due.getProperty("value")), 5_000, "the day is not in the form");
    assert.equal((await driver.findElements(By.css("form.edit select option:checked"))).length, 1);
    await snap("task-form");
    const wide = await driver.executeScript("return [...document.querySelectorAll('body *')].filter((e) => e.getBoundingClientRect().right > innerWidth + 1).map((e) => e.outerHTML.slice(0, 80))");
    assert.deepEqual(wide, [], "the form is wider than its place");
    assert.ok(await driver.executeScript("return document.documentElement.scrollWidth <= innerWidth"), "the page scrolls sideways");
    await driver.findElement(By.xpath('//form[contains(@class, "edit")]//button[normalize-space(.)="Cancel"]')).click();
  });
});

// Before the first right click: the driver never reports its release, and the next press then starts no drag.
test("dragging an event moves it with Undo and opens no form; the end follows the start", { skip }, async () => {
  const event = By.xpath(`//button[contains(@class, "event")][.//strong[normalize-space(.)="${SUBJECT}"]]`);
  const label = () => driver.findElement(event).findElement(By.css("span")).getText();
  await inView("Calendar", async () => {
    await driver.findElement(By.xpath('//button[normalize-space(.)="Today"]')).click();
    // One wide column: in the week, events of earlier runs leave each only a sliver.
    await driver.findElement(By.xpath('//button[normalize-space(.)="Day"]')).click();
    await waitFor(async () => (await driver.findElements(By.css(".column"))).length === 1);
    // From 23:30 on, the event's half hour is tomorrow's first.
    const tomorrow = !(await driver.wait(until.elementLocated(event), 3_000).catch(() => null));
    if (tomorrow) await driver.findElement(By.css('button[aria-label="Next"]')).click();
    const at = await driver.wait(until.elementLocated(event), 10_000);
    await driver.executeScript("arguments[0].scrollIntoView({ block: 'center' })", at);
    const before = await label();
    // Two hours to where the day has room.
    const way = tomorrow || new Date().getHours() < 12 ? 1 : -1;
    await hoverOver(event);
    await driver.actions().press().move({ origin: "pointer", y: 40 * way }).move({ origin: "pointer", y: 56 * way }).release().perform();
    await waitFor(until.elementLocated(By.xpath('//*[@role="status"][contains(., "Event moved")]')));
    assert.equal((await driver.findElements(By.css("dialog[open]"))).length, 0, "the form opened");
    assert.notEqual(await label(), before);
    await driver.findElement(By.xpath('//button[normalize-space(.)="Undo"]')).click();
    await waitFor(async () => (await label().catch(() => "")) === before);

    await driver.findElement(event).click();
    const fields = By.css("dialog[open] .when input");
    await driver.wait(until.elementLocated(fields), 10_000, "a click no longer opens the event");
    const type = async (index, text) => {
      await (await driver.findElements(fields))[index].click();
      await driver.actions().sendKeys(text).perform();
    };
    const shown = async () => Promise.all((await driver.findElements(fields)).map((field) => field.getProperty("value")));
    await type(0, "2027-03-04");
    await type(1, "915");
    await type(3, "1015");
    await (await driver.findElements(fields))[2].click();
    assert.deepEqual((await shown()).map((text) => text.replace(/\s/g, " ")), ["Thu, 3/4/2027", "9:15 AM", "Thu, 3/4/2027", "10:15 AM"]);
    // One click chooses a day, and another a time; the end follows the start.
    await (await driver.findElements(fields))[0].click();
    await driver.findElement(By.css('.popup button[aria-label="Friday, March 5, 2027"]')).click();
    await (await driver.findElements(fields))[1].click();
    await driver.findElement(By.xpath('//*[@role="listbox"]//button[starts-with(normalize-space(.), "11:30")]')).click();
    assert.deepEqual((await shown()).map((text) => text.replace(/\s/g, " ")), ["Fri, 3/5/2027", "11:30 AM", "Fri, 3/5/2027", "12:30 PM"]);
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Cancel"]')).click();
  });
});

test("the month shows the events, opens a day and moves an event to another one", { skip }, async () => {
  const chip = By.xpath(`//button[contains(@class, "chip")][contains(., "${SUBJECT}")]`);
  const dayOf = () =>
    driver.executeScript("return arguments[0].closest('.date').querySelector('.number').getAttribute('aria-label')", driver.findElement(chip));
  await inView("Calendar", async () => {
    await driver.findElement(By.xpath('//button[normalize-space(.)="Today"]')).click();
    await driver.findElement(By.xpath('//button[normalize-space(.)="Month"]')).click();
    await waitFor(async () => (await driver.findElements(By.css(".date"))).length === 42);
    // Events of earlier runs may leave no room for this one.
    await driver.executeScript("window.resizeTo?.(1900, 1190)");
    await driver.wait(until.elementLocated(chip), 10_000, "the event is not in the month");
    const before = await dayOf();
    const { width } = await driver.findElement(By.css(".date")).getRect();
    const sunday = before.startsWith("Sunday");
    await hoverOver(chip);
    await driver.actions().press().move({ origin: "pointer", x: 10 }).move({ origin: "pointer", x: Math.round(sunday ? -width : width) - 10 }).release().perform();
    await waitFor(until.elementLocated(By.xpath('//*[@role="status"][contains(., "Event moved")]')));
    assert.notEqual(await dayOf(), before);
    await driver.findElement(By.xpath('//button[normalize-space(.)="Undo"]')).click();
    await waitFor(async () => (await dayOf().catch(() => "")) === before);
    await driver.findElement(By.css(".number.today")).click();
    await waitFor(async () => (await driver.findElements(By.css(".column"))).length === 1);
    await driver.findElement(By.xpath('//button[normalize-space(.)="Week"]')).click();
  });
});

test("a chosen reminder reaches the server, and a due one shows and opens its event", { skip }, async () => {
  const calendars = (name, args) => jmap([[`CalendarEvent/${name}`, args]], ["calendars"]).then(([result]) => result);
  const title = `${SUBJECT} now`;
  const alerts = { 1: { "@type": "Alert", action: "display", trigger: { "@type": "OffsetTrigger", offset: "PT0S" } } };
  let added;
  const ours = async (title) => (await calendars("get", { ids: null })).list.find((e) => e.title === title);
  await inView("Calendar", async () => {
    const event = By.xpath(`//button[contains(@class, "event")][.//strong[normalize-space(.)="${SUBJECT}"]]`);
    await driver.executeScript("arguments[0].click()", await driver.wait(until.elementLocated(event), 10_000));
    const reminder = await driver.wait(until.elementLocated(By.xpath('//form//label[span[normalize-space(.)="Reminder"]]/select')), 10_000, "no reminders to choose");
    assert.equal(await reminder.findElement(By.css("option:checked")).getText(), "15 minutes before");
    await reminder.findElement(By.xpath('option[normalize-space(.)="1 hour before"]')).click();
    // Saving also fetches the other event, whose reminder is due soon.
    const { created } = await calendars("set", { create: { new: { "@type": "Event", calendarIds: (await ours(SUBJECT)).calendarIds, title, start: new Date(Date.now() + 20_000).toISOString().slice(0, 19), timeZone: "Etc/UTC", duration: "PT1H", alerts } } });
    added = created?.new?.id;
    assert.ok(added, "the server did not take the event");
    await driver.findElement(By.css('form button[type="submit"]')).click();
    const offsets = async () => Object.values((await ours(SUBJECT)).alerts ?? {}).map((alert) => alert.trigger.offset);
    await waitFor(async () => ["-PT60M", "-PT1H"].includes((await offsets()).join()));
  });

  const told = () => desktop.shown.find((notice) => notice.title === title);
  await driver.wait(told, 60_000, "no reminder");
  assert.match(told().body, /^\d{1,2}:\d{2} [AP]M$/);
  await driver.findElement(By.css('nav.rail button[aria-label="Tasks"]')).click();
  desktop.click(told());
  const frame = await driver.findElement(By.css('iframe[title="Calendar"]'));
  await driver.wait(until.elementIsVisible(frame), 10_000, "calendar not shown");
  await inView("Calendar", async () => {
    await waitFor(async () => (await driver.findElement(By.css("form input.title")).getProperty("value").catch(() => "")) === title);
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Cancel"]')).click();
  });
  await calendars("set", { destroy: [added] });
});

// Before the first right click: after one the driver can think that button is still down, and then no drag starts.
test("a guest is invited from the calendar, answers, and is told when the event is deleted", { skip }, async () => {
  // In small letters: typing a capital first sometimes loses its Shift.
  const title = `tasting ${Date.now()}`;
  const guest = { name: `Sam Guest ${Date.now()}`, email: "sam@example.com" };
  const contacts = (args) => jmap([["ContactCard/set", args]], ["contacts"]).then(([result]) => result);
  const [{ list: books }] = await jmap([["AddressBook/get", { ids: null }]], ["contacts"]);
  const card = { "@type": "Card", version: "1.0", addressBookIds: { [books[0].id]: true }, name: { full: guest.name }, emails: { e: { address: guest.email } } };
  const contact = (await contacts({ create: { new: card } })).created.new.id;
  const calendars = (name, args) => jmap([[`CalendarEvent/${name}`, args]], ["calendars"]).then(([result]) => result);
  const ours = async () => (await calendars("get", { ids: null })).list.find((e) => e.title === title);
  const event = By.xpath(`//button[contains(@class, "event")][.//strong[normalize-space(.)="${title}"]]`);
  const open = async () => driver.executeScript("arguments[0].click()", await driver.wait(until.elementLocated(event), 10_000, "no event"));
  const synced = async () => {
    await driver.switchTo().defaultContent();
    const search = await driver.findElement(By.css('header.top-bar input[role="combobox"]'));
    await search.click();
    await search.sendKeys("sync now", Key.ENTER);
    // It shows the mail.
    await driver.wait(until.elementIsVisible(await driver.findElement(By.css('iframe[title="Mail"]'))), 5_000);
    await driver.findElement(By.css('nav.rail button[aria-label="Calendar"]')).click();
    await driver.switchTo().frame(await driver.findElement(By.css('iframe[title="Calendar"]')));
  };
  // The contact comes with a sync.
  await driver.findElement(By.css('header.top-bar input[role="combobox"]')).sendKeys("sync now", Key.ENTER);
  await inView("Contacts", async () => waitFor(until.elementLocated(By.xpath(`//*[contains(text(), "${guest.name}")]`)), 15_000));
  await inView("Calendar", async () => {
    await driver.findElement(By.xpath('//button[normalize-space(.)="Day"]')).click();
    await driver.findElement(By.xpath('//header//button[normalize-space(.)="New event"]')).click();
    await driver.wait(until.elementLocated(By.css("form input.title")), 5_000).sendKeys(title);
    assert.equal(await driver.findElement(By.css('form button[type="submit"]')).getText(), "Save");
    const field = await driver.findElement(By.css('form input[aria-label="Add a name or address"]'));
    await field.click();
    await field.sendKeys(`sam ${guest.name.split(" ").at(-1)}`);
    await waitFor(async () => (await driver.findElements(By.css('[role="listbox"] [role="option"]'))).length === 1);
    await snap("guest-suggested");
    await field.sendKeys(Key.ENTER);
    await field.sendKeys("nobody", Key.ENTER);
    await driver.findElement(By.css('form button[type="submit"]')).click();
    await waitFor(until.elementLocated(By.xpath('//form//p[@role="alert"][contains(., "nobody")]')));
    await field.sendKeys(Key.chord(Key.CONTROL, "a"), Key.BACK_SPACE);
    await snap("guest-added");
    assert.equal(await driver.findElement(By.css('form button[type="submit"]')).getText(), "Send");
    await driver.findElement(By.css('form button[type="submit"]')).click();
    await waitFor(until.elementLocated(By.xpath('//*[contains(text(), "sent to the guests")]')));
    const invited = Object.entries((await ours()).participants ?? {}).find(([, p]) => JSON.stringify(p).includes(guest.email));
    assert.ok(invited, "the server knows no guest");

    // As the server takes in an answer.
    const { updated } = await calendars("set", { update: { [(await ours()).id]: { [`participants/${invited[0]}/participationStatus`]: "accepted" } } });
    assert.ok(updated, "the answer was not taken");
    await synced();
    await waitFor(async () => {
      await open();
      const accepted = await driver.findElements(By.xpath('//form//span[contains(@class, "answer")][normalize-space(.)="Accepted"]'));
      if (!accepted.length) await driver.findElement(By.xpath('//form//button[normalize-space(.)="Cancel"]')).click();
      return accepted.length === 1;
    }, 20_000);
    assert.equal(await driver.findElement(By.css('form button[type="submit"]')).getText(), "Save");
    await snap("guest-accepted");
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Cancel"]')).click();
  });

  // Dragged: the guests hear of it only after a question.
  const { start: planned } = await ours();
  await inView("Calendar", async () => {
    const drag = async () => {
      const origin = await driver.wait(until.elementLocated(event), 10_000);
      await driver.executeScript("arguments[0].scrollIntoView({ block: 'center' })", origin);
      await hoverOver(event);
      await driver.actions().press().move({ origin: Origin.POINTER, y: -20 }).move({ origin: Origin.POINTER, y: -28 }).release().perform();
    };
    const answer = async (label) => {
      await (await driver.wait(until.elementLocated(By.xpath(`//dialog[starts-with(@aria-label, "Move")]//button[normalize-space(.)="${label}"]`)), 5_000, "moved without a question")).click();
      await waitFor(async () => (await driver.findElements(By.css("dialog[open]"))).length === 0);
    };
    await drag();
    await snap("guest-move");
    await answer("Cancel");
    assert.equal((await ours()).start, planned);
    await drag();
    await answer("Send");
    await waitFor(async () => (await ours()).start !== planned);
  });

  const { uid, start } = await ours();
  const compact = (time) => time.replace(/[-:]|\.\d+/g, "");
  const lines = [
    "BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//Example//EN", "METHOD:REPLY", "BEGIN:VEVENT", `UID:${uid}`, `DTSTAMP:${compact(new Date().toISOString())}`,
    `DTSTART:${compact(start)}`, `SUMMARY:${title}`, `ORGANIZER:mailto:${USER}`, `ATTENDEE;CN=Sam Guest;PARTSTAT=ACCEPTED:mailto:${guest.email}`, "END:VEVENT", "END:VCALENDAR", "",
  ];
  const subject = `Accepted ${Date.now()}`;
  await deliver({ subject, text: "Yes", from: guest, attachment: { text: lines.join("\r\n"), type: "text/calendar", name: "reply.ics" } });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await waitFor(until.elementLocated(By.xpath('//article//section[@aria-label="Answer to your invitation"]//p[contains(., "accepted your invitation")]')));
    await snap("guest-answer");
  });

  await inView("Calendar", async () => {
    await open();
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Delete"]')).click();
    const question = await driver.wait(until.elementLocated(By.css(`dialog[aria-label*="${title}"]`)), 5_000, "deleted without a question");
    await snap("guest-delete");
    await question.findElement(By.xpath('.//button[normalize-space(.)="Delete"]')).click();
    await waitFor(async () => !(await ours()), 15_000);
  });
  await contacts({ destroy: [contact] });
});

test("the account's tasks come over CalDAV: added, edited, completed and taken back on the server", { skip }, async () => {
  await inView("Tasks", async () => {
    const list = By.xpath(`//aside//button[.//span[contains(., "${USER}")]]`);
    await waitFor(until.elementLocated(list), 30_000);
    await driver.findElement(list).click();
    await driver.findElement(By.css("form.add input")).sendKeys(TASK);
    assert.ok(await atOnce(await driver.findElement(By.css("form.add")), "requestSubmit", 'li[id^="t-adding"]'), "the new task does not show at once");
    await onServer(TASK, false);

    const row = By.xpath(`//li[.//button[contains(@class, "title")][contains(., "${TASK}")]]`);
    await waitFor(until.elementLocated(row));
    // The server's answer draws the row anew, maybe between finding and clicking it.
    await waitFor(() => driver.findElement(row).findElement(By.css("button.title")).click().then(() => true, () => false));
    const title = await driver.wait(until.elementLocated(By.css("form.edit input.big")), 10_000);
    await title.sendKeys(" now");
    await driver.findElement(By.css('form.edit input[aria-label="Due"]')).click();
    await driver.actions().sendKeys("3/7/2030").perform();
    await driver.findElement(By.xpath('//form[contains(@class, "edit")]//button[normalize-space(.)="Save"]')).click();
    await onServer(`${TASK} now`, false);

    const edited = By.xpath(`//li[.//button[contains(@class, "title")][contains(., "${TASK} now")]]`);
    await waitFor(until.elementLocated(edited));
    await waitFor(async () => /Mar 7/.test(await driver.findElement(edited).getText()));
    // A click on a day chooses it, and the next one saves.
    await driver.findElement(edited).findElement(By.css("button.title")).click();
    await driver.wait(until.elementLocated(By.css('form.edit input[aria-label="Due"]')), 5_000).click();
    await driver.wait(until.elementLocated(By.css('.popup button[aria-label*="March 8, 2030"]')), 5_000, "no month").click();
    await driver.findElement(By.xpath('//form[contains(@class, "edit")]//button[normalize-space(.)="Save"]')).click();
    await waitFor(async () => /Mar 8/.test(await driver.findElement(edited).getText()));
    await driver.findElement(edited).findElement(By.css('input[type="checkbox"]')).click();
    await onServer(`${TASK} now`, true);
    await driver.wait(until.elementLocated(By.xpath('//*[@role="status"]//button[normalize-space(.)="Undo"]')), 5_000, "no Undo").click();
    await onServer(`${TASK} now`, false);
  });
});

test("a message's sender becomes a contact, who can be changed, written to and deleted", { skip }, async () => {
  const cards = async () => (await jmap([["ContactCard/get", { ids: null }]], ["contacts"]))[0].list;
  const field = (label) => By.xpath(`//form//label[span[normalize-space(.)="${label}"]]/input`);
  const press = async (scope, label) => (await driver.wait(until.elementLocated(By.xpath(`//${scope}//button[normalize-space(.)="${label}"]`)), 5_000, `no ${label}`)).click();
  const sender = `sam-${Date.now()}@example.com`;
  const subject = `Hello from Sam ${Date.now()}`;
  await deliver({ subject, text: "Hello", from: { name: "Sam Example", email: sender } });
  await inView("Mail", async () => {
    await driver.wait(until.elementLocated(row(subject)), 30_000).click();
    await more("Add sender to contacts");
  });
  await inView("Contacts", async () => {
    const given = await driver.wait(until.elementLocated(field("First name")), 10_000, "no form");
    assert.equal(await given.getProperty("value"), "Sam");
    assert.equal(await driver.findElement(By.css('form input[type="email"]')).getProperty("value"), sender);
    await snap("contact-form");
    await press("form", "Save");
    await waitFor(async () => /Sam Example/.test(await driver.findElement(By.css("article h1")).getText()));
  });
  const stored = async () => (await cards()).find((c) => JSON.stringify(c).includes(sender));
  await driver.wait(stored, 15_000, "the contact is not on the server");
  await inView("Contacts", async () => {
    await press("article", "Edit");
    await driver.wait(until.elementLocated(field("Company")), 5_000).sendKeys("Example Ltd");
    await press("form", "Save");
  });
  await driver.wait(async () => JSON.stringify(await stored()).includes("Example Ltd"), 15_000, "the company is not on the server");
  await snap("contact");
  await inView("Contacts", () => press("article", sender));
  await inView("Mail", async () => {
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000, "no new message");
    await waitFor(async () => (await form.getText()).includes("Sam") || (await driver.executeScript("return [...arguments[0].querySelectorAll('input')].map((i) => i.value).join()", form)).includes(sender));
    await driver.findElement(inForm("Discard")).click();
  });
  await inView("Contacts", async () => {
    await press("article", "Delete");
    await press('div[@role="alertdialog"]', "Delete");
  });
  await driver.wait(async () => !(await stored()), 15_000, "the contact is still on the server");
  await driver.findElement(By.css('nav.rail button[aria-label="Mail"]')).click();
});

test("a folder's menu opens it and starts editing the folders", { skip }, async () => {
  await inView("Mail", async () => {
    const item = (label) => By.xpath(`//div[@role="menu"]//button[normalize-space(.)="${label}"]`);
    await driver.actions().contextClick(await driver.findElement(folder("Archive"))).perform();
    await driver.wait(until.elementLocated(item("Open")), 5_000, "no menu").click();
    await waitFor(async () => (await driver.findElement(folder("Archive")).getAttribute("aria-current")) === "true");

    await driver.actions().contextClick(await driver.findElement(folder("Inbox"))).perform();
    await driver.wait(until.elementLocated(item("Edit folders")), 5_000).click();
    await waitFor(until.elementLocated(By.css("li.editing")));
    // The folder list widens as editing starts and carries the button along: a click before it settles misses.
    await waitFor(() => driver.executeScript("return document.querySelector('nav').getAnimations().length === 0"));
    await driver.findElement(By.css('button.edit[aria-pressed="true"]')).click();
    await waitFor(async () => (await driver.findElements(By.css("li.editing"))).length === 0);
  });
});

test("opening a message while writing one keeps the new one as a draft and shows the message", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Inbox"]]')).click();
    await waitFor(async () => (await listed()).length === 1, 30_000);
    await newMessage();
    await driver.wait(until.elementLocated(By.css("form.compose")), 10_000).findElement(By.css(".editor")).sendKeys("Not finished yet");
    await (await listed())[0].findElement(By.css("button")).click();
    await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === SUBJECT);
    assert.equal((await driver.findElements(By.css("form.compose"))).length, 0, "the compose form stays");
    await driver.wait(until.elementLocated(By.xpath('//*[normalize-space(.)="Draft saved"]')), 10_000, "no draft toast");
  });
});

test("the cursor is where the user goes on writing: To, then Subject, and Cc once asked for", { skip }, async () => {
  const type = (...keys) => driver.actions().sendKeys(...keys).perform();
  await inView("Mail", async () => {
    await newMessage();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    const field = (label) => form.findElement(By.xpath(`.//label[span[normalize-space(.)="${label}"]]//input`));
    const value = async (label) => (await field(label)).getAttribute("value");
    await type("maria", Key.TAB, "workshop notes");
    assert.deepEqual([await value("To"), await value("Subject")], ["maria", "workshop notes"]);
    await form.findElement(By.xpath('.//button[normalize-space(.)="Cc"]')).click();
    await type("alex");
    assert.deepEqual([await value("To"), await value("Cc")], ["maria", "alex"]);

    const editor = await form.findElement(By.css(".editor"));
    await editor.sendKeys("website");
    await driver.executeScript("getSelection().selectAllChildren(arguments[0])", editor);
    await form.findElement(By.xpath('.//button[normalize-space(.)="Link"]')).click();
    await type("example.com", Key.ENTER);
    assert.equal(await editor.findElement(By.css("a")).getAttribute("href"), "https://example.com/");
    await form.findElement(By.xpath('.//button[normalize-space(.)="Discard"]')).click();
  });
});

test("a primary button stays readable under the mouse", { skip }, async () => {
  await inView("Mail", async () => {
    const button = await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]'));
    const contrast = () =>
      driver.executeScript(
        `const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
        const luminance = (color) => {
          canvas.fillStyle = color;
          canvas.fillRect(0, 0, 1, 1);
          const [r, g, b] = [...canvas.getImageData(0, 0, 1, 1).data].map((c) => (c / 255 <= 0.04045 ? c / 255 / 12.92 : ((c / 255 + 0.055) / 1.055) ** 2.4));
          return 0.2126 * r + 0.7152 * g + 0.0722 * b;
        };
        const style = getComputedStyle(arguments[0]);
        const [dark, light] = [luminance(style.color), luminance(style.backgroundColor)].sort((a, b) => a - b);
        return (light + 0.05) / (dark + 0.05);`,
        button,
      );
    await driver.actions().move({ origin: button }).perform();
    await driver.wait(async () => driver.executeScript("return arguments[0].matches(':hover')", button), 5_000);
    await driver.sleep(500); // the colour fades in
    assert.ok((await contrast()) >= 4.5, `contrast ${await contrast()}`);
  });
});

test("a message being written moves into a window of its own and back", { skip }, async () => {
  const main = await driver.getWindowHandle();
  await inView("Mail", async () => {
    await newMessage();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await form.findElement(By.css(".editor")).sendKeys("written in two windows");
    await form.findElement(By.xpath('.//button[normalize-space(.)="New window"]')).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
  });
  await secondWindow("no compose window");
  await driver.switchTo().window((await driver.getAllWindowHandles()).find((h) => h !== main));
  try {
    await driver.switchTo().frame(await driver.wait(until.elementLocated(By.css('iframe[title="Mail"]')), 10_000));
    const text = await driver.wait(until.elementLocated(By.css("form.compose .editor")), 10_000);
    await waitFor(async () => (await text.getText()) === "written in two windows");
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Back to main window"]')).click();
  } finally {
    await driver.switchTo().window(main);
  }
  await driver.wait(async () => (await driver.getAllWindowHandles()).length === 1, 10_000, "the compose window stays open");
  await inView("Mail", async () => {
    const text = await driver.wait(until.elementLocated(By.css("form.compose .editor")), 10_000, "not back in the main window");
    await waitFor(async () => (await text.getText()) === "written in two windows");
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Discard"]')).click();
  });
});

test("a message clicked while another is being discarded opens, and no draft stays", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await waitFor(async () => (await listed()).length === 1, 30_000);
    await newMessage();
    await (await driver.wait(until.elementLocated(By.css("form.compose .editor")), 10_000)).sendKeys("never mind this");
    const discard = await driver.findElement(By.xpath('//form//button[normalize-space(.)="Discard"]'));
    // Both at once: the form saves before it goes, which is over too soon for two clicks by the driver.
    await driver.executeScript("arguments[0].click(); arguments[1].click()", discard, await (await listed())[0].findElement(By.css("button")));
    await waitFor(until.elementLocated(By.xpath(`//article//h1[contains(., "${SUBJECT}")]`)));
    await driver.findElement(folder("Drafts")).click();
    // The draft goes with the notice that offers to undo it.
    await waitFor(async () => (await driver.findElements(By.xpath('//*[@role="status"][contains(., "Draft discarded")]'))).length === 0);
    await driver.wait(async () => (await driver.findElements(row("never mind this"))).length === 0, 10_000, "the discarded draft stays");
    await driver.findElement(folder("Inbox")).click();
  });
});

test("Mark as unread marks the open message unread on the server, and Mark as read again", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Inbox"]]')).click();
    await waitFor(async () => (await listed()).length === 1, 30_000);
    await (await listed())[0].findElement(By.css("button")).click();
    await waitFor(async () => (await seenOfSeeded()) === true);
    await more("Mark as unread");
    await waitFor(async () => (await seenOfSeeded()) === false);
    await more("Mark as read");
    await waitFor(async () => (await seenOfSeeded()) === true);
  });
});

test("Sync now fetches a message that just arrived", { skip }, async () => {
  const subject = `Arrived just now ${Date.now()}`;
  await deliver({ subject, text: "Hello again" });
  await inView("Mail", async () => {
    const sync = By.xpath('//nav//button[normalize-space(.)="Sync now"]');
    await driver.findElement(sync).click();
    await waitFor(until.elementLocated(By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]`)), 30_000);
    await waitFor(until.elementLocated(sync));
  });
});

test("closed, the app runs on and tells of new mail, and a click opens the message", { skip }, async () => {
  const told = (title) => desktop.shown.find((n) => n.title === title);
  const visible = () => driver.executeScript("return document.visibilityState === 'visible'");
  // What the first sync brought was no news.
  assert.equal(told("Alex Example"), undefined);
  closeWindow("Dockpost");
  await waitFor(async () => !(await visible()));
  await waitFor(() => told("Dockpost")?.body.includes("keeps running"));

  const subject = `News for <you> ${Date.now()}`;
  await deliver({ subject, text: "Just in", from: { name: "Robin News", email: "robin@example.com" } });
  await waitFor(() => told("Robin News"), 30_000);
  assert.equal(told("Robin News").body, subject.replace("<", "&lt;").replace(">", "&gt;"));

  // The icon in the panel counts it, and a click on the icon brings the window back.
  await waitFor(() => /^Dockpost \(\d+\)$/.test(panel().title));
  assert.equal(panel().menuOnly, false);
  if (process.env.SHOTS) writeFileSync(`${process.env.SHOTS}/panel.json`, JSON.stringify(panel()));
  panel("click");
  await waitFor(visible);
  closeWindow("Dockpost");
  await waitFor(async () => !(await visible()));

  desktop.click(told("Robin News"));
  await waitFor(visible);
  await inView("Mail", () => waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === subject));
});

test("Load this time shows a message's remote images once, without trusting the sender", { skip }, async () => {
  const subject = `With a picture ${Date.now()}`;
  await deliver({ subject, html: '<p>Look</p><img src="https://images.example.com/picture.png" alt="">' });
  await inView("Mail", async () => {
    const row = By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]//button`);
    await waitFor(until.elementLocated(row), 30_000);
    await driver.findElement(row).click();
    const once = By.xpath('//article//button[normalize-space(.)="Load this time"]');
    await driver.wait(until.elementLocated(once), 10_000, "no remote content banner").click();
    await waitFor(async () => (await driver.findElements(once)).length === 0);
    // Another message and back: the sender is still not trusted.
    await (await listed())[0].findElement(By.css("button")).click();
    await driver.findElement(row).click();
    await driver.wait(until.elementLocated(once), 10_000, "the sender became trusted");
  });
});

test("an image inside a message shows in its place and not among the attachments", { skip }, async () => {
  const subject = `With a logo ${Date.now()}`;
  const logo = readFileSync(join(import.meta.dirname, "../crates/dockpost-app/icons/32x32.png"));
  await deliver({ subject, html: '<p>Regards</p><img src="cid:logo@example.com" alt="">', logo });
  await inView("Mail", async () => {
    await openMessage(subject);
    await driver.switchTo().frame(await driver.wait(until.elementLocated(By.css("article iframe")), 10_000));
    await driver.wait(async () => (await driver.findElement(By.css("img")).then((i) => i.getRect()).catch(() => ({}))).width === 32, 10_000, "the image does not show");
    await driver.switchTo().parentFrame();
    assert.equal((await driver.findElements(By.css('section[aria-label="Attachments"] button'))).length, 0);
  });
});

test("a clicked link asks before it opens, and the message stays", { skip }, async () => {
  const subject = `With a link ${Date.now()}`;
  await deliver({ subject, html: '<p>Read on</p><a href="https://example.com/more">the article</a>' });
  const inMessage = (body) =>
    inView("Mail", async () => {
      await driver.switchTo().frame(await driver.wait(until.elementLocated(By.css('iframe[title="Message body"]')), 10_000));
      return body();
    });
  await inView("Mail", async () => {
    const row = By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]//button`);
    await waitFor(until.elementLocated(row), 30_000);
    await driver.findElement(row).click();
    await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === subject);
  });
  await inMessage(async () => (await driver.wait(until.elementLocated(By.css("a")), 10_000, "no link in the message")).click());
  const target = await driver.wait(until.elementLocated(By.css("dialog[open] .target")), 10_000, "no question about the link");
  assert.equal(await target.getText(), "https://example.com/more");
  await driver.findElement(By.xpath('//dialog[@open]//button[normalize-space(.)="Cancel"]')).click();
  await driver.wait(async () => (await driver.findElements(By.css("dialog[open]"))).length === 0, 10_000, "the dialog stays open");
  await inMessage(async () => assert.equal((await driver.findElements(By.css("a"))).length, 1, "the message is gone"));
});

test("a new message shows the account it is sent from", { skip }, async () => {
  await inView("Mail", async () => {
    await newMessage();
    const from = await driver.wait(until.elementLocated(By.css("form.compose select")), 10_000);
    await waitFor(async () => (await from.findElement(By.css("option:checked")).getText().catch(() => "")) === USER);
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Discard"]')).click();
  });
});

test("a formatted message goes out with an HTML body and its plain-text alternative", { skip }, async () => {
  const subject = `Formatted ${Date.now()}`;
  await inView("Mail", async () => {
    await newMessage();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await address(form, subject);
    const editor = await form.findElement(By.css(".editor"));
    await editor.click();
    await editor.sendKeys("hello ");
    await form.findElement(By.css('button[aria-label="Bold"]')).click();
    await editor.sendKeys("world");
    // Clicked, not Ctrl Enter: the previous scenario's toast must not cover Send (#121).
    await form.findElement(By.xpath('.//button[normalize-space(.)="Send"]')).click();
  });
  await driver.wait(async () => (await sentBodies(subject)) !== null, 20_000, "not on the server");
  const { html, text } = await sentBodies(subject);
  assert.match(html, /<b>world<\/b>/);
  assert.equal(text.trim(), "hello world");
});

/** The attachments of the sent message with `subject` as the server keeps them, name to content. */
async function sentFiles(subject) {
  const auth = { Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}` };
  const session = await (await fetch(`${SERVER}/.well-known/jmap`, { headers: auth })).json();
  const [, { list }] = await jmap([
    ["Email/query", { filter: sentWith(subject) }],
    ["Email/get", { "#ids": { resultOf: "0", name: "Email/query", path: "/ids" }, properties: ["attachments"] }],
  ]);
  if (!list.length) return null;
  const files = {};
  for (const { blobId, name, type } of list[0].attachments) {
    const url = session.downloadUrl
      .replace("{accountId}", session.primaryAccounts["urn:ietf:params:jmap:mail"])
      .replace("{blobId}", blobId)
      .replace("{name}", "file")
      .replace("{type}", encodeURIComponent(type));
    files[name] = await (await fetch(url, { headers: auth })).text();
  }
  return files;
}

test("files stay with a draft, can be removed, and go out with the message", { skip }, async () => {
  const subject = `With files ${Date.now()}`;
  // Read in one go: the list may render again between finding a name and reading it.
  const attached = () =>
    driver.executeScript(
      `return [...document.querySelectorAll('form.compose ul[aria-label="Attachments"] .name')].map((n) => n.title)`,
    );
  await inView("Mail", async () => {
    await newMessage();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await address(form, subject);
    await form.findElement(By.css("button.attach")).click();
    await waitFor(async () => (await attached()).join() === PICKED.join());

    // Closed and opened again from the drafts, the files are still there.
    await form.findElement(By.xpath('.//button[normalize-space(.)="Close"]')).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Drafts"]]')).click();
    const draft = By.xpath(`//ul[@aria-label="Drafts on this device"]//button[contains(., "${subject}")]`);
    await driver.wait(until.elementLocated(draft), 10_000, "no local draft").click();
    await waitFor(async () => (await attached()).length === PICKED.length);

    await driver.findElement(By.css(`button[aria-label="Remove ${PICKED[1]}"]`)).click();
    await waitFor(async () => (await attached()).join() === PICKED[0]);
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Send"]')).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0, 20_000);
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Inbox"]]')).click();
  });
  await driver.wait(async () => (await sentFiles(subject)) !== null, 20_000, "not on the server");
  assert.deepEqual(await sentFiles(subject), { [PICKED[0]]: `content of ${PICKED[0]}` });
});

test("a draft from another device opens for writing, stays as it is unless changed, and goes out with its file", { skip }, async () => {
  const subject = `Begun elsewhere ${Date.now()}`;
  const [cc, bcc] = [[{ email: "sam@example.org" }], [{ email: "robin@example.org" }]];
  const from = { email: USER };
  await deliver({ subject, text: "To be continued", role: "drafts", keywords: { $draft: true }, from, cc, bcc, attachment: { name: "plan.txt", text: "the plan" } });
  const onServer = async () => (await jmap([["Email/query", { filter: { subject } }]]))[0].ids;
  // The server's search takes a moment to know it.
  await driver.wait(async () => (await onServer()).length === 1, 10_000, "the draft is not on the server");
  const before = await onServer();
  const field = (label) => driver.findElement(By.xpath(`//form//label[span[normalize-space(.)="${label}"]]//input`));
  const values = () => Promise.all(["To", "Cc", "Bcc", "Subject"].map(async (label) => (await field(label)).getAttribute("value")));
  const file = By.css('form.compose ul[aria-label="Attachments"] .name[title="plan.txt"]');
  const open = async () => {
    // The row may be drawn again between finding and clicking it.
    await waitFor(() => driver.findElement(row(subject)).findElement(By.css("button")).click().then(() => true, () => false), 30_000);
    await waitFor(until.elementLocated(file));
  };
  await inView("Mail", async () => {
    await driver.findElement(folder("Drafts")).click();
    await open();
    assert.deepEqual(await values(), [USER, "sam@example.org", "robin@example.org", subject]);
    assert.equal(await driver.findElement(By.css("form.compose .editor")).getText(), "To be continued");

    await driver.findElement(inForm("Close")).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
    assert.deepEqual(await onServer(), before);

    await open();
    await set(await field("Cc"), "");
    await set(await field("Bcc"), "");
    await driver.findElement(inForm("Send")).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0, 20_000);
    await driver.findElement(folder("Inbox")).click();
  });
  await driver.wait(async () => (await sentFiles(subject)) !== null, 20_000, "not on the server");
  assert.deepEqual(await sentFiles(subject), { "plan.txt": "the plan" });
  await driver.wait(async () => !(await onServer()).includes(before[0]), 10_000, "the draft is still there");
});

/** Opens a new message to the test account and returns its form. */
async function write(subject) {
  await newMessage();
  const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
  await address(form, subject);
  return form;
}

const inForm = (label) => By.xpath(`//form//button[normalize-space(.)="${label}"]`);
const subjectField = By.xpath('//form//label[span[normalize-space(.)="Subject"]]//input');
const reopened = (subject) =>
  waitFor(async () => (await driver.findElement(subjectField).then((i) => i.getAttribute("value")).catch(() => "")) === subject);

test("Undo takes a message back before it goes out", { skip }, async () => {
  const subject = `Taken back ${Date.now()}`;
  await inView("Mail", async () => {
    await write(subject);
    await driver.findElement(inForm("Send")).click();
    await driver.wait(until.elementLocated(By.xpath('//*[@role="status"]//button[normalize-space(.)="Undo"]')), 5_000, "no undo").click();
    await reopened(subject);
    // Longer than the message would have waited.
    await driver.sleep(10_000);
    assert.equal(await sentBodies(subject), null, "it went out all the same");
    await driver.findElement(inForm("Discard")).click();
  });
});

test("a message planned for later waits above the list, can be edited, and goes out on request", { skip }, async () => {
  const subject = `Planned ${Date.now()}`;
  const waiting = (label) => By.xpath(`//*[contains(@class, "outbox")][contains(., "Goes out") and contains(., "${subject}")]//button[normalize-space(.)="${label}"]`);
  const plan = async () => {
    await driver.findElement(inForm("Send later")).click();
    await driver.wait(until.elementLocated(By.xpath('//form//button[starts-with(normalize-space(.), "Tomorrow")]')), 5_000).click();
  };
  await inView("Mail", async () => {
    await write(subject);
    await plan();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
    assert.equal((await driver.findElements(waiting("Edit"))).length, 0, "it waits above the Inbox");
    await driver.findElement(folder("Drafts")).click();
    await driver.wait(until.elementLocated(waiting("Edit")), 10_000, "not in the outbox").click();
    await reopened(subject);
    // The time it was planned for is still there to choose again.
    const later = await driver.wait(until.elementLocated(By.css("form .later")), 5_000, "the time is gone");
    assert.match(await later.getText(), /was going to be sent/);
    assert.equal(await later.findElement(By.css('input[type="time"]')).getAttribute("value"), "08:00");
    await driver.findElement(inForm("Schedule")).click();
    await driver.wait(until.elementLocated(waiting("Send now")), 10_000, "not in the outbox again");
    assert.equal(await sentBodies(subject), null, "it went out at once");
    await driver.findElement(waiting("Send now")).click();
    await driver.findElement(folder("Inbox")).click();
  });
  await driver.wait(async () => (await sentBodies(subject)) !== null, 20_000, "not on the server");
});

test("Unsubscribe shows for a mailing list only and writes to the address the list gives", { skip }, async () => {
  const [plain, list] = [`Not a list ${Date.now()}`, `Newsletter ${Date.now()}`];
  await deliver({ subject: plain, text: "Hello" });
  await deliver({ subject: list, text: "News", headers: { "header:List-Unsubscribe": " <mailto:leave@example.org?subject=stop>" } });
  const link = By.xpath('//article//button[normalize-space(.)="Unsubscribe"]');
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(list);
    await driver.wait(until.elementLocated(link), 10_000, "no Unsubscribe").click();
    const dialog = await driver.wait(until.elementLocated(By.css("dialog[open]")), 5_000);
    assert.match(await dialog.getText(), /leave@example\.org/);
    await dialog.findElement(By.xpath('.//button[normalize-space(.)="Write the message"]')).click();
    await reopened("stop");
    const to = await driver.findElement(By.xpath('//form//label[span[normalize-space(.)="To"]]//input')).getAttribute("value");
    assert.equal(to, "leave@example.org");
    await driver.findElement(inForm("Discard")).click();
    await openMessage(plain);
    await driver.sleep(1_000);
    assert.equal((await driver.findElements(link)).length, 0, "Unsubscribe on a personal message");
  });
});

test("a snoozed message waits in its own folder with its time, and comes back on request", { skip }, async () => {
  const subject = `Think about it ${Date.now()}`;
  await deliver({ subject, text: "No hurry" });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await driver.findElement(By.css("body")).sendKeys("b");
    const tomorrow = By.xpath('//*[@role="menu"]//button[starts-with(@aria-label, "Tomorrow, ")]');
    await driver.wait(until.elementLocated(tomorrow), 5_000, "no time to choose");
    await snap("snooze");
    await driver.findElement(tomorrow).click();
    await waitFor(async () => (await driver.findElements(row(subject))).length === 0);
    await waitFor(until.elementLocated(folder("Snoozed")), 20_000);
    await driver.findElement(folder("Snoozed")).click();
    await openMessage(subject);
    assert.match(await driver.findElement(row(subject)).findElement(By.css("time")).getAttribute("title"), /^Snoozed until/);
  });
  await driver.wait(async () => !(await rolesOf(subject)).includes("inbox"), 15_000, "still in the inbox on the server");
  await snap("snoozed");
  await inView("Mail", () => more("Bring back now"));
  await reaches(subject, "inbox");
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await waitFor(until.elementLocated(row(subject)));
  });
});

test("the newsletters list who can be unsubscribed from, and clean up what they sent", { skip }, async () => {
  const stamp = Date.now();
  const [list, plain] = [`list-${stamp}@example.org`, `friend-${stamp}@example.org`];
  const subjects = [1, 2].map((n) => `Offers ${stamp} ${n}`);
  const headers = { "header:List-Unsubscribe": ` <mailto:leave@example.org?subject=stop-${stamp}>` };
  for (const subject of subjects) await deliver({ subject, text: "News", headers, from: { name: "Daily Offers", email: list } });
  for (const n of [1, 2]) await deliver({ subject: `Hi ${stamp} ${n}`, text: "Hello", from: { name: "Friend", email: plain } });
  const item = `//main//li[contains(., "${list}")]`;
  const press = async (scope, label) => (await driver.wait(until.elementLocated(By.xpath(`${scope}//button[normalize-space(.)="${label}"]`)), 5_000, `no ${label}`)).click();
  await inView("Newsletters", async () => {
    await waitFor(until.elementLocated(By.xpath(item)), 30_000);
    assert.equal((await driver.findElements(By.xpath(`//main//li[contains(., "${plain}")]`))).length, 0, "a friend is no newsletter");
    await snap("newsletters");
    await press(item, "Unsubscribe");
    const dialog = await driver.wait(until.elementLocated(By.css("dialog[open]")), 5_000);
    await waitFor(async () => /leave@example\.org/.test(await dialog.getText()));
    assert.equal(await sentBodies(`stop-${stamp}`), null, "sent before the user agreed");
    await press("//dialog[@open]", "Unsubscribe");
    await waitFor(until.elementLocated(By.xpath(`${item}[contains(., "Unsubscribed on")]`)));
  });
  await driver.wait(async () => (await sentBodies(`stop-${stamp}`)) !== null, 20_000, "the list was not told");
  await inView("Newsletters", async () => {
    await press(item, "Clean up");
    await waitFor(async () => /2 messages are in the inbox/.test(await driver.findElement(By.css("dialog[open]")).getText()));
    await snap("newsletters-clear");
    await press("//dialog[@open]", "Delete");
  });
  for (const subject of subjects) await reaches(subject, "trash");
  await inView("Newsletters", () => press('//*[@role="status"]', "Undo"));
  for (const subject of subjects) await reaches(subject, "inbox");
  await driver.findElement(By.css('nav.rail button[aria-label="Mail"]')).click();
});

test("files dropped on the form go out with the message", { skip }, async () => {
  const subject = `Dropped ${Date.now()}`;
  await inView("Mail", async () => {
    const form = await write(subject);
    // The driver cannot drag from the desktop; these are the events a drop sends.
    await driver.executeScript(
      `const data = new DataTransfer();
      data.items.add(new File(["dropped Grüße"], "dropped.txt", { type: "text/plain" }));
      for (const type of ["dragover", "drop"]) arguments[0].dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data }));`,
      form,
    );
    await waitFor(until.elementLocated(By.css('form.compose ul .name[title="dropped.txt"]')));
    // Pasting: a file is attached, and a file's bare address leaves the text alone.
    const paste = (script) =>
      driver.executeScript(
        `const data = new DataTransfer(); ${script}
        arguments[0].dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }));`,
        form.findElement(By.css(".editor")),
      );
    await driver.wait(until.elementIsEnabled(driver.findElement(inForm("Send"))), 5_000);
    await paste('data.items.add(new File(["pasted"], "pasted.txt", { type: "text/plain" }));');
    await waitFor(until.elementLocated(By.css('form.compose ul .name[title="pasted.txt"]')));
    await paste('data.setData("text/plain", "file:///home/jane/notes.txt");');
    await waitFor(until.elementLocated(By.xpath('//form//*[@role="alert"][contains(., "To attach a file")]')));
    await driver.wait(until.elementIsEnabled(driver.findElement(inForm("Send"))), 5_000).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0, 20_000);
  });
  await driver.wait(async () => (await sentFiles(subject)) !== null, 20_000, "not on the server");
  assert.deepEqual(await sentFiles(subject), { "dropped.txt": "dropped Grüße", "pasted.txt": "pasted" });
});

test("an attachment opens as a read-only copy or is saved, and one that could run something is only saved", { skip }, async () => {
  const subject = `With a file ${Date.now()}`;
  const [name, script] = [`notes-${Date.now()}.txt`, `run-${Date.now()}.sh`];
  await deliver({ subject, text: "See the file.", attachment: { name, text: "the notes" } });
  await deliver({ subject: `${subject} b`, text: "Run it.", attachment: { name: script, text: "echo" } });
  const files = (label) => By.xpath(`//section[@aria-label="Attachments"]//button[${label}]`);
  const saved = (file) => waitFor(until.elementLocated(By.xpath(`//*[@role="status"][contains(., "Saved to Downloads as ${file}")]`)));
  await inView("Mail", async () => {
    const row = (text) => By.xpath(`//section[@aria-label="Messages"]//li[.//span[contains(@class, "subject")][normalize-space(.)="${text}"]]//button`);
    await waitFor(until.elementLocated(row(subject)), 30_000);
    await driver.findElement(row(subject)).click();
    await driver.wait(until.elementLocated(files(`contains(., "${name}")`)), 10_000, "no attachment shown").click();
    await waitFor(() => existsSync(OPENED));
    const copy = readFileSync(OPENED, "utf8").trim();
    assert.equal(readFileSync(copy, "utf8"), "the notes");
    assert.equal(statSync(copy).mode & 0o222, 0, "the copy can be written to");
    assert.ok(!existsSync(join(process.env.HOME, "Downloads", name)), "opening saved the file");
    await driver.findElement(files(`@aria-label="Save ${name} to Downloads"`)).click();
    await saved(name);

    await waitFor(until.elementLocated(row(`${subject} b`)), 30_000);
    await driver.findElement(row(`${subject} b`)).click();
    await driver.wait(until.elementLocated(files(`contains(., "${script}")`)), 10_000, "no script shown").click();
    await saved(script);
    assert.equal(readFileSync(OPENED, "utf8").trim(), copy, "the script was opened");
  });
  assert.equal(readFileSync(join(process.env.HOME, "Downloads", name), "utf8"), "the notes");
});

test("a folder is marked as read at once, before the server knows, and Undo takes it back", { skip }, async () => {
  const [name, count] = [`Bulk${Date.now()}`, 20];
  const [{ created }] = await jmap([["Mailbox/set", { create: { bulk: { name } } }]]);
  const letter = (n) => ({
    mailboxIds: { [created.bulk.id]: true },
    from: [{ email: "bulk@example.org" }],
    subject: `${name} ${n}`,
    textBody: [{ partId: "1", type: "text/plain" }],
    bodyValues: { 1: { value: "One of many" } },
  });
  await jmap([["Email/set", { create: Object.fromEntries(Array.from({ length: count }, (_, n) => [`m${n}`, letter(n)])) }]]);
  const seen = async () => {
    const [, { list }] = await jmap([
      ["Email/query", { filter: { inMailbox: created.bulk.id } }],
      ["Email/get", { "#ids": { resultOf: "0", name: "Email/query", path: "/ids" }, properties: ["keywords"] }],
    ]);
    return list.filter((e) => e.keywords?.$seen).length;
  };
  const unread = By.css("section.list button.message.unread");
  await inView("Mail", async () => {
    await driver.wait(until.elementLocated(folder(name)), 30_000, "no new folder").click();
    await waitFor(async () => (await driver.findElements(unread)).length === count, 30_000);
    await driver.actions().contextClick(await driver.findElement(folder(name))).perform();
    const item = await driver.wait(until.elementLocated(By.css('[role="menu"] button[aria-label="Mark folder as read"]')), 5_000);
    const took = await driver.executeAsyncScript(
      `const [item, done] = arguments, start = performance.now();
       item.click();
       const look = () => document.querySelector("section.list button.message.unread") && performance.now() - start < 10000 ? requestAnimationFrame(look) : done(performance.now() - start);
       look();`,
      item,
    );
    assert.ok(took < 400, `the rows changed after ${Math.round(took)} ms`);
    await driver.wait(async () => (await seen()) === count, 30_000, "the server was not told");
    await driver.sleep(2000); // what the server reports of it comes in
    const number = By.xpath(`//nav//button[contains(@class, "folder")][.//span[@title="${name}"]]//span[contains(@class, "count")]`);
    assert.equal((await driver.findElements(number)).length, 0, "the number of unread messages came back");
    await driver.wait(until.elementLocated(By.xpath('//*[@role="status"]//button[normalize-space(.)="Undo"]')), 5_000, "no Undo").click();
    await waitFor(async () => (await driver.findElements(unread)).length === count);
    await driver.wait(async () => (await seen()) === 0, 30_000, "Undo did not reach the server");
  });
});

/** Whether the server keeps the message with exactly this subject as read. */
async function isSeen(subject) {
  const [, { list }] = await jmap([
    ["Email/query", { filter: { subject } }],
    ["Email/get", { "#ids": { resultOf: "0", name: "Email/query", path: "/ids" }, properties: ["subject", "keywords"] }],
  ]);
  return Boolean(list.find((e) => e.subject === subject).keywords?.$seen);
}

test("a right click acts on a message without opening it, and one that opens by itself stays unread until clicked", { skip }, async () => {
  const word = `Menu${Date.now()}`;
  const at = (minutes) => `${new Date(Date.now() - minutes * 60_000).toISOString().slice(0, 19)}Z`;
  // Newer than all others, so that the three stand together.
  for (const [n, text] of ["one", "two", "three"].entries()) await deliver({ subject: `${word} ${text}`, text, receivedAt: at(n - 3) });
  const heading = async () => driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "");
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await waitFor(until.elementLocated(row(`${word} three`)), 30_000);
    const before = await heading();
    const two = await driver.findElement(row(`${word} two`));
    // The driver's pointer does not scroll by itself.
    await driver.executeScript("arguments[0].scrollIntoView({ block: 'center' })", two);
    await driver.actions().contextClick(two).perform();
    await waitFor(until.elementLocated(By.css('[role="menu"]')));
    if (process.env.SHOTS) writeFileSync(`${process.env.SHOTS}/menu.png`, Buffer.from(await driver.takeScreenshot(), "base64"));
    await pickItem("Archive");
    await waitFor(async () => (await driver.findElements(row(`${word} two`))).length === 0);
    assert.equal(await heading(), before, "the right click opened a message");
    await driver.wait(async () => (await rolesOf(`${word} two`)) === "archive", 15_000, "not archived");
    assert.equal(await isSeen(`${word} two`), false);

    await driver.findElement(row(`${word} one`)).click();
    await waitFor(async () => (await heading()) === `${word} one`);
    await driver.findElement(toolbar("Archive")).click();
    await waitFor(async () => (await heading()) === `${word} three`);
    await waitFor(until.elementLocated(By.css('article iframe[title="Message body"]')));
    await new Promise((resolve) => setTimeout(resolve, 1500));
    assert.equal(await isSeen(`${word} three`), false, "the next message counts as read");
    await driver.findElement(By.css('article iframe[title="Message body"]')).click();
    await driver.wait(async () => isSeen(`${word} three`), 10_000, "a click into the message does not count");
  });
});

test("a conversation shows all its messages, the read ones as lines", { skip }, async () => {
  const subject = `Thread${Date.now()}`;
  const id = (n) => `${subject}-${n}@example.org`;
  const at = (minutes) => `${new Date(Date.now() - minutes * 60_000).toISOString().slice(0, 19)}Z`;
  const thread = (n) => ({ messageId: [id(n)], ...(n > 1 && { inReplyTo: [id(n - 1)], references: [id(n - 1)] }) });
  await deliver({ subject, text: "first", receivedAt: at(4), headers: thread(1), keywords: { $seen: true }, from: { name: "Ann", email: "ann@example.org" } });
  await deliver({ subject: `Re: ${subject}`, text: "second", receivedAt: at(3), headers: thread(2), from: { name: "Bob", email: "bob@example.org" } });
  await deliver({ subject: `Re: ${subject}`, text: "third", receivedAt: at(2), headers: thread(3), from: { name: "Cleo", email: "cleo@example.org" } });
  await deliver({ subject: `Re: ${subject}`, text: "mine", receivedAt: at(1), headers: thread(4), keywords: { $seen: true }, from: { name: "Jane Doe", email: USER }, role: "sent" });
  const part = (name) => `//article/section[@aria-label="${name}"]`;
  const open = async (name) => (await driver.findElement(By.xpath(`${part(name)}//button[@aria-expanded]`)).getAttribute("aria-expanded")) === "true";
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    const entry = By.xpath(`//section[@aria-label="Messages"]/ul/li[contains(., "${subject}")][.//*[@aria-label="4 messages"]]//button`);
    await waitFor(until.elementLocated(entry), 30_000);
    await driver.findElement(entry).click();
    await waitFor(until.elementLocated(By.xpath(part("Ann"))));
    const order = await driver.executeScript(`return [...document.querySelectorAll("article > section[aria-label], article > .who")].map((e) => e.getAttribute("aria-label") ?? e.textContent.trim().split(" ")[0]).filter((l) => l !== "Attachments")`);
    assert.deepEqual(order, ["Jane Doe", "Cleo", "Bob", "Ann"]);
    assert.deepEqual([await open("Jane Doe"), await open("Bob"), await open("Ann")], [false, true, false]);
    await driver.wait(async () => (await driver.findElements(By.css('article iframe[title="Message body"]'))).length === 2, 10_000, "not both unread messages show");
    if (process.env.SHOTS) writeFileSync(`${process.env.SHOTS}/conversation.png`, Buffer.from(await driver.takeScreenshot(), "base64"));
    await driver.findElement(By.xpath(`${part("Ann")}//button[@aria-expanded]`)).click();
    await waitFor(until.elementLocated(By.xpath(`${part("Ann")}//iframe`)));
    assert.ok(await driver.executeScript("return arguments[0].getBoundingClientRect().bottom <= innerHeight + 1", await driver.findElement(By.xpath(part("Ann")))), "it opened out of sight");
    if (process.env.SHOTS) writeFileSync(`${process.env.SHOTS}/unfolded.png`, Buffer.from(await driver.takeScreenshot(), "base64"));
    await driver.findElement(By.xpath(`${part("Ann")}//button[normalize-space(.)="Reply"]`)).click();
    await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await waitFor(() => driver.executeScript(`return [...document.querySelectorAll("form.compose input")].some((i) => i.value.includes("ann@example.org"))`));
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Discard"]')).click();
  });
});

test("the list names today, marks attachments, and shows only unread or flagged messages on request", { skip }, async () => {
  const word = `Filter ${Date.now()}`;
  await deliver({ subject: `${word} read`, text: "one", keywords: { $seen: true }, attachment: { name: "plan.txt", text: "the plan" } });
  await deliver({ subject: `${word} unread`, text: "two" });
  await deliver({ subject: `${word} flagged`, text: "three", keywords: { $seen: true, $flagged: true } });
  const shows = async () => {
    const texts = await driver.executeScript(`return [...document.querySelectorAll('section.list .subject')].map((e) => e.textContent)`);
    return ["read", "unread", "flagged"].filter((kind) => texts.includes(`${word} ${kind}`)).join();
  };
  const view = async (label) => {
    await driver.findElement(By.css("#view")).click();
    await pickItem(label);
  };
  await inView("Mail", async () => {
    const folders = await driver.executeScript(`return [...document.querySelectorAll("nav button.folder [title]")].map((e) => e.title)`);
    assert.equal(folders[0], "Inbox", folders.join());
    await driver.findElement(folder("Inbox")).click();
    await waitFor(async () => (await shows()) === "read,unread,flagged", 30_000);
    assert.match(await driver.findElement(row(`${word} read`)).findElement(By.css("time")).getText(), /^Today \d/);
    assert.equal((await driver.findElements(By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${word}")]//*[@aria-label="Attachments"]`))).length, 1);

    await view("Only unread");
    await waitFor(async () => (await shows()) === "unread");
    // Read by opening it, the message stays until the user turns to another.
    await openMessage(`${word} unread`);
    assert.equal(await shows(), "unread");
    await view("Only flagged");
    await waitFor(async () => /flagged$/.test(await shows()));
    if (process.env.SHOTS) writeFileSync(join(process.env.SHOTS, "filter.png"), await driver.takeScreenshot(), "base64");
    await driver.findElement(By.xpath('//button[normalize-space(.)="Show all"]')).click();
    await waitFor(async () => (await shows()) === "read,unread,flagged");
  });
});

test("deleting moves a message to the trash with Undo, and from there for good after asking", { skip }, async () => {
  const subject = `To delete ${Date.now()}`;
  await deliver({ subject, text: "Not needed" });
  const trash = await folderName("trash");
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await driver.actions().sendKeys(Key.DELETE).perform();
    await driver.wait(until.elementLocated(By.xpath('//button[normalize-space(.)="Undo"]')), 10_000, "no Undo");
    await reaches(subject, "trash");
    await driver.findElement(By.xpath('//button[normalize-space(.)="Undo"]')).click();
    await reaches(subject, "inbox");

    await openMessage(subject);
    await driver.findElement(toolbar("Delete")).click();
    await reaches(subject, "trash");
    await driver.findElement(folder(trash)).click();
    await openMessage(subject);
    const answer = (label) => driver.wait(until.elementLocated(By.xpath(`//dialog//button[normalize-space(.)="${label}"]`)), 5_000, "no question").click();
    await driver.findElement(toolbar("Delete")).click();
    await answer("Cancel");
    assert.equal(await rolesOf(subject), "trash");
    await driver.findElement(toolbar("Delete")).click();
    await answer("Delete for good");
    await reaches(subject, "");
  });
});

test("a message moves to a folder from its menu and by dragging, and to junk and back", { skip }, async () => {
  const subject = `To move ${Date.now()}`;
  await deliver({ subject, text: "Somewhere else" });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await more("Move to folder …");
    await pickItem("Archive");
    await reaches(subject, "archive");

    await driver.findElement(folder("Archive")).click();
    // The events a drag sends; the driver's own mouse does not start one.
    const drag = async () =>
      driver.executeScript(
        `const data = new DataTransfer();
        const fire = (type, element) => element.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data }));
        fire("dragstart", arguments[0]);
        requestAnimationFrame(() => { fire("dragover", arguments[1]); fire("drop", arguments[1]); });`,
        await driver.findElement(row(subject)),
        await driver.findElement(folder("Inbox")),
      );
    // As in openMessage, the row may go away before the script gets it.
    await waitFor(() => drag().then(() => true, () => false));
    await reaches(subject, "inbox");

    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await more("Junk");
    await reaches(subject, "junk");
    await driver.findElement(folder(await folderName("junk"))).click();
    await openMessage(subject);
    await more("Not junk");
    await reaches(subject, "inbox");
  });
});

test("a message shows To and Cc, and Reply all answers everyone but the user, with the original quoted", { skip }, async () => {
  const subject = `For three ${Date.now()}`;
  await deliver({
    subject,
    html: "<p>Lunch on <b>Friday</b>?</p>",
    to: [{ email: USER }, { name: "Joe", email: "joe@example.org" }],
    cc: [{ name: "Ann", email: "ann@example.org" }],
  });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await waitFor(async () => /To: jane@example.com, Joe\s*Cc: Ann/.test(await driver.findElement(By.css("article header")).getText()));
    await driver.findElement(toolbar("Reply all")).click();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    const field = (label) => form.findElement(By.xpath(`.//label[span[normalize-space(.)="${label}"]]//input`)).getAttribute("value");
    assert.deepEqual(
      [await field("To"), await field("Cc"), await field("Subject")],
      ["Sam Sender <sam@example.org>, Joe <joe@example.org>", "Ann <ann@example.org>", `Re: ${subject}`],
    );
    // The cursor waits above the quote.
    await driver.actions().sendKeys("yes").perform();
    const text = await form.findElement(By.css(".editor")).getText();
    assert.match(text, /^yes\s+On .* Sam Sender wrote:\s*Lunch on Friday\?$/);
    assert.equal(await form.findElement(By.css("blockquote b")).getText(), "Friday");
    await form.findElement(By.xpath('.//button[normalize-space(.)="Discard"]')).click();
  });
});

test("an invitation is answered in the message, and the answer stays", { skip }, async () => {
  const title = `Kickoff ${Date.now()}`;
  const at = (hours) => new Date(Date.now() + 48 * 3_600_000 + hours * 3_600_000).toISOString().replace(/[-:]|\.\d+/g, "");
  const lines = [
    "BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//Example//EN", "METHOD:REQUEST", "BEGIN:VEVENT",
    `UID:${title.replace(" ", "-")}@example.com`, `DTSTAMP:${at(-48)}`, `DTSTART:${at(0)}`, `DTEND:${at(1)}`,
    `SUMMARY:${title}`, "LOCATION:Room 4", "RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=5",
    "ORGANIZER;CN=The Team:mailto:sam@example.com", `ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:${USER}`,
    "END:VEVENT", "END:VCALENDAR", "",
  ];
  const subject = `Please come ${Date.now()}`;
  await deliver({ subject, text: "See you there?", attachment: { text: lines.join("\r\n"), type: "text/calendar", name: "invite.ics" } });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    const card = By.css('article section[aria-label="Invitation"]');
    await waitFor(async () => (await driver.findElements(card)).length === 1);
    const text = await driver.findElement(card).getText();
    for (const part of [title, "Room 4", "Every 2 weeks · 5×", "The Team <sam@example.com>"]) assert.ok(text.includes(part), text);
    await snap("invitation");

    const choice = (label) => driver.findElement(card).findElement(By.xpath(`.//button[normalize-space(.)="${label}"]`));
    const chosen = `article section[aria-label="Invitation"] button[aria-pressed="true"]`;
    assert.ok(await atOnce(await choice("Accept"), "click", chosen), "the click shows nothing until the server answers");
    await reaches(`Accepted: ${title}`, "sent");
    await waitFor(async () => (await choice("Decline")).isEnabled());
    await snap("invitation-accepted");
    assert.equal((await driver.findElements(By.css('article section[aria-label="Invitation"] [role="alert"]'))).length, 0);

    await choice("Show in calendar").click();
  });
  // A meeting of someone else: only the reminder can be changed.
  await inView("Calendar", async () => {
    const event = By.xpath(`//button[contains(@class, "event")][.//strong[normalize-space(.)="${title}"]]`);
    await driver.executeScript("arguments[0].click()", await driver.wait(until.elementLocated(event), 10_000, "the day does not show"));
    assert.equal(await driver.wait(until.elementLocated(By.css("form input.title")), 5_000).isEnabled(), false);
    await waitFor(until.elementLocated(By.xpath('//form//p[contains(., "can change this event")]')));
    assert.ok(await driver.findElement(By.xpath('//form//label[span[normalize-space(.)="Reminder"]]/select')).isEnabled());
    await snap("meeting-of-others");
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Cancel"]')).click();
  });
  await inView("Mail", async () => {
    const card = By.css('article section[aria-label="Invitation"]');
    const choice = (label) => driver.findElement(card).findElement(By.xpath(`.//button[normalize-space(.)="${label}"]`));
    const chosen = `article section[aria-label="Invitation"] button[aria-pressed="true"]`;
    await openMessage(SUBJECT);
    assert.equal((await driver.findElements(card)).length, 0);
    await openMessage(subject);
    await waitFor(async () => (await driver.findElements(By.css(chosen))).length === 1);
    assert.equal(await driver.findElement(By.css(chosen)).getText(), "Accept");

    // Another mind: the organizer hears of it, and the chosen button changes.
    await (await choice("Decline")).click();
    await reaches(`Declined: ${title}`, "sent");
    assert.equal(await driver.findElement(By.css(chosen)).getText(), "Decline");
  });
});

test("a forwarded message takes its text and attachments along, and Sent lists whom it went to", { skip }, async () => {
  const subject = `To forward ${Date.now()}`;
  const passedOn = `Passed on ${Date.now()}`;
  await deliver({ subject, text: "See the file.", attachment: { name: "plan.txt", text: "the plan" } });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(subject);
    await driver.findElement(toolbar("Forward")).click();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await waitFor(async () => (await driver.findElements(By.css('form.compose ul .name[title="plan.txt"]'))).length === 1);
    assert.equal(await form.findElement(By.xpath('.//label[span[normalize-space(.)="Subject"]]//input')).getAttribute("value"), `Fwd: ${subject}`);
    // A subject of its own: the server's search also finds the original for "Fwd: …".
    await address(form, passedOn);
    await form.findElement(By.xpath('.//button[normalize-space(.)="Send"]')).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0, 20_000);
  });
  await driver.wait(async () => (await sentBodies(passedOn)) !== null, 20_000, "not on the server");
  assert.match((await sentBodies(passedOn)).text, /Forwarded message\s+From: Sam Sender <sam@example.org>[\s\S]*> See the file\./);
  assert.deepEqual(await sentFiles(passedOn), { "plan.txt": "the plan" });
  const sent = await folderName("sent");
  await inView("Mail", async () => {
    await driver.findElement(folder(sent)).click();
    await waitFor(until.elementLocated(row(passedOn)), 30_000);
    // Not getText(): the list renders again as the sync goes on, and then it can be empty.
    const from = () => driver.executeScript("return arguments[0].querySelector('.from').textContent", driver.findElement(row(passedOn)));
    await waitFor(async () => (await from().catch(() => "")) === "To jane@example.com");
    await driver.findElement(folder("Inbox")).click();
  });
});

test("Ctrl+A leaves the interface alone and still selects a field's text", { skip }, async () => {
  const selectAll = () => driver.actions().keyDown(Key.CONTROL).sendKeys("a").keyUp(Key.CONTROL).perform();
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await openMessage(SUBJECT);
    await selectAll();
    assert.equal(await driver.executeScript("return getSelection().toString()"), "");
    await newMessage();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await form.findElement(By.css(".editor")).sendKeys("all of this");
    await selectAll();
    assert.equal(await driver.executeScript("return getSelection().toString()"), "all of this");
    await form.findElement(By.xpath('.//button[normalize-space(.)="Discard"]')).click();
  });
});

test("a narrow window shows the list or the message, with the folders on request", { skip }, async () => {
  const before = await driver.manage().window().getRect();
  await driver.manage().window().setRect({ ...before, width: 720 });
  const shown = async (locator) => (await driver.findElements(locator)).length > 0 && (await driver.findElement(locator).isDisplayed());
  const list = By.css('section[aria-label="Messages"]');
  try {
    await inView("Mail", async () => {
      await waitFor(async () => !(await shown(By.css("nav"))));
      if (!(await shown(list))) await driver.findElement(By.css('button[aria-label="Back to the list"]')).click();
      await waitFor(() => shown(list));
      await openMessage(SUBJECT);
      await driver.actions().keyDown(Key.CONTROL).sendKeys("a").keyUp(Key.CONTROL).perform();
      await waitFor(() => shown(list));
      await driver.actions().sendKeys(Key.ESCAPE).perform();
      await waitFor(async () => !(await shown(list)));
      assert.equal(await shown(list), false, "the list stays beside the message");
      assert.ok((await driver.findElement(By.css("article")).getRect()).width > 500, "the message is narrow");
      await driver.findElement(By.css('button[aria-label="Back to the list"]')).click();
      await waitFor(() => shown(list));
      await driver.findElement(By.css('.bar button[aria-label="Folders"]')).click();
      await waitFor(() => shown(folder("Archive")));
      await driver.findElement(folder("Inbox")).click();
      await waitFor(async () => !(await shown(By.css("nav"))));
    });
  } finally {
    await driver.manage().window().setRect(before);
  }
});

test("the account's name and signature go out with a message, to a suggested address, and typing can be undone", { skip }, async () => {
  const [earlier, subject] = [`Hello ${Date.now()}`, `Signed ${Date.now()}`];
  await deliver({ subject: earlier, text: "Hello" });
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  const details = await driver.wait(until.elementLocated(By.css("dialog[open] details.identity")), 10_000);
  await details.findElement(By.css("summary")).click();
  await driver.wait(until.elementLocated(By.css("dialog[open] details.identity input")), 5_000);
  await set(await details.findElement(By.css("input")), "Jane Doe");
  await set(await details.findElement(By.css("textarea")), "Jane\nExample Ltd");
  await driver.findElement(By.css('dialog[open] button[aria-label="Close"]')).click();

  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    await waitFor(until.elementLocated(row(earlier)), 30_000);
    const form = await write(subject);
    const editor = await form.findElement(By.css(".editor"));
    await waitFor(async () => /Example Ltd/.test(await editor.getText()));

    const to = await driver.findElement(By.id("compose-to"));
    await to.clear();
    // By the name: the organizer of a meeting answered before has a similar address.
    await to.sendKeys("sam sender");
    await waitFor(until.elementLocated(By.css('#compose-to-people li[aria-selected="true"]')));
    await driver.actions().sendKeys(Key.ENTER).perform();
    await waitFor(async () => (await to.getAttribute("value")) === "Sam Sender <sam@example.org>, ");
    // Back to the test account, which can be read again.
    await address(form, subject);

    await editor.click();
    const press = (key) => driver.actions().keyDown(Key.CONTROL).sendKeys(key).keyUp(Key.CONTROL).perform();
    await driver.executeScript("getSelection().collapse(arguments[0], 0)", editor);
    await driver.actions().sendKeys("good morning").perform();
    await waitFor(async () => /good morning/.test(await editor.getText()));
    await press("z");
    await waitFor(async () => !/good morning/.test(await editor.getText()));
    await press("y");
    await waitFor(async () => /good morning/.test(await editor.getText()));
    await driver.findElement(inForm("Send")).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0, 20_000);
  });
  await driver.wait(async () => (await sentBodies(subject)) !== null, 20_000, "not on the server");
  assert.match((await sentBodies(subject)).text, /^good morning\s+Jane\s+Example Ltd$/);
  const [, { list }] = await jmap([
    ["Email/query", { filter: sentWith(subject) }],
    ["Email/get", { "#ids": { resultOf: "0", name: "Email/query", path: "/ids" }, properties: ["from"] }],
  ]);
  assert.deepEqual(list[0].from, [{ name: "Jane Doe", email: USER }]);
});

test("several messages are picked and moved to the trash together, and one Undo brings them back", { skip }, async () => {
  const batch = `Batch ${Date.now()}`;
  const subjects = ["a", "b", "c"].map((n) => `${batch} ${n}`);
  // Above everything else and in this order, so a range holds just them.
  const receivedAt = (i) => `${new Date(Date.now() + (i + 1) * 60_000).toISOString().slice(0, 19)}Z`;
  for (const [i, subject] of subjects.entries()) await deliver({ subject, text: "One of several", receivedAt: receivedAt(i) });
  const picked = (label) =>
    waitFor(async () => (await driver.findElement(By.css(".list > .picked")).then((e) => e.getAttribute("aria-label")).catch(() => "")) === label);
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    for (const subject of subjects) await waitFor(until.elementLocated(row(subject)), 30_000);
    const click = (subject, init) =>
      driver.executeScript("arguments[0].querySelector(arguments[2]).dispatchEvent(new MouseEvent('click', { bubbles: true, ...arguments[1] }))", driver.findElement(row(subject)), init, init.avatar ? ".avatar" : ".subject");
    // With Shift and the arrows from the open message, and Escape lets go. Sent, not typed, for the lost Shift.
    const press = (init) => driver.executeScript("document.body.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...arguments[0] }))", init);
    await openMessage(subjects[2]);
    await press({ key: "ArrowDown", shiftKey: true });
    await picked("2 messages selected");
    await press({ key: "ArrowDown", shiftKey: true });
    await picked("3 messages selected");
    await press({ key: "ArrowUp", shiftKey: true });
    await picked("2 messages selected");
    await press({ key: "Escape" });
    await waitFor(async () => (await driver.findElements(By.css(".list > .picked"))).length === 0);

    await click(subjects[2], { avatar: true });
    await picked("1 message selected");
    await click(subjects[0], { shiftKey: true });
    await picked("3 messages selected");
    await click(subjects[1], { ctrlKey: true });
    await picked("2 messages selected");
    await driver.actions().sendKeys(Key.DELETE).perform();
    await driver.wait(until.elementLocated(By.xpath('//button[normalize-space(.)="Undo"]')), 10_000, "no Undo");
    await reaches(subjects[0], "trash");
    await reaches(subjects[2], "trash");
    assert.equal(await rolesOf(subjects[1]), "inbox", "a message not picked moved too");
    await driver.findElement(By.xpath('//button[normalize-space(.)="Undo"]')).click();
    await reaches(subjects[0], "inbox");
    await reaches(subjects[2], "inbox");
    await picked("2 messages selected");
    await driver.findElement(folder("Inbox")).click();
  });
});

test("a conversation is one row with the user's answer, moves as a whole or in part, and can be turned off", { skip }, async () => {
  const subject = `Picnic ${Date.now()}`;
  const id = (n) => `${subject.replace(" ", "-")}-${n}@example.org`;
  const at = (minutes) => `${new Date(Date.now() - minutes * 60_000).toISOString().slice(0, 19)}Z`;
  await deliver({ subject, text: "Shall we have a picnic?", receivedAt: at(3), headers: { messageId: [id(1)] } });
  const answers = (n) => ({ messageId: [id(n)], inReplyTo: [id(n - 1)], references: [id(n - 1)] });
  await deliver({ subject: `Re: ${subject}`, text: "Yes, on Sunday.", receivedAt: at(2), headers: answers(2), from: { name: "Jane Doe", email: USER }, role: "sent" });
  await deliver({ subject: `Re: ${subject}`, text: "I will bring cake.", receivedAt: at(1), headers: answers(3) });
  const inList = (xpath) => By.xpath(`//section[@aria-label="Messages"]/ul/li[contains(., "${subject}")]${xpath}`);
  const parts = inList('//ul[@aria-label="Messages in the conversation"]/li');
  const shows = (count, locator) => waitFor(async () => (await driver.findElements(locator)).length === count);
  const undo = async () => {
    await driver.wait(until.elementLocated(By.xpath('//button[normalize-space(.)="Undo"]')), 5_000, "no Undo").click();
  };
  const roles = async () => (await rolesOf(subject)).split(",").sort().join();
  const reach = (expected) => waitFor(async () => (await roles()) === expected, 15_000);

  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    // By content, as the driver reads no text that is scrolled away.
    await waitFor(until.elementLocated(inList('[.//*[@aria-label="3 messages"]]//*[contains(@class, "from")][contains(., "Sam, me")]')), 30_000);
    await shows(1, inList(""));
    await driver.findElement(inList("//button")).click();
    await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === `Re: ${subject}`);
    await shows(0, parts);

    // As a whole: only what is in the Inbox moves.
    await driver.findElement(toolbar("Archive")).click();
    await reach("archive,archive,sent");
    await shows(0, inList(""));
    await undo();
    await reach("inbox,inbox,sent");
    await shows(1, inList(""));

    // In part: the message moves and the conversation stays.
    await driver.findElement(inList('//button[@aria-expanded="false"]')).click();
    await shows(3, parts);
    await shows(1, inList('//ul/li[2][contains(., "Sent Items")]'));
    await driver.findElement(inList("//ul/li[3]//button")).click();
    await waitFor(async () => (await driver.findElement(By.css("article h1")).getText()) === subject);
    await driver.findElement(toolbar("Delete")).click();
    await reach("inbox,sent,trash");
    await shows(2, parts);
    await undo();
    await reach("inbox,inbox,sent");
    await shows(3, parts);
    await shows(1, inList('//ul/li[3]//button[contains(@class, "active")]'));
    if (process.env.SHOTS) writeFileSync(`${process.env.SHOTS}/open.png`, Buffer.from(await driver.takeScreenshot(), "base64"));

    const group = async () => {
      await driver.findElement(By.id("view")).click();
      await pickItem("Group conversations");
    };
    await group();
    await shows(2, inList(""));
    await group();
    await shows(1, inList(""));
  });
});

test("the search shows more messages than the first eight on request", { skip }, async () => {
  const word = `Many${Date.now()}`;
  for (let i = 0; i < 10; i++) await deliver({ subject: `${word} ${i}`, text: "One of many" });
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    for (let i = 0; i < 10; i++) await waitFor(until.elementLocated(row(`${word} ${i}`)), 30_000);
  });
  const found = () => driver.findElements(By.xpath(`//*[@id="command-results"]/li[@role="option"][contains(., "${word}")]`));
  await driver.findElement(By.css(".top-bar input")).sendKeys(word);
  await waitFor(async () => (await found()).length === 8);
  await driver.findElement(By.id("search-more")).click();
  await waitFor(async () => (await found()).length === 10);
  assert.equal((await driver.findElements(By.id("search-more"))).length, 0);
  await driver.actions().sendKeys(Key.ESCAPE).perform();
});

/** Clicks a folder; tells whether that marked it before anything was loaded, and what each frame of the next second showed. */
const clickFolder = async (name) =>
  driver.executeAsyncScript(
    `const [button, done] = arguments, frames = [], start = performance.now();
     const count = (rows) => document.querySelectorAll("section.list > ul" + rows + " > li:not([inert])").length;
     const see = () => frames.push({ rows: count(":not(.skeleton)"), placeholders: count(".skeleton") });
     button.click();
     queueMicrotask(() => {
       see();
       const marked = button.getAttribute("aria-current") === "true";
       const look = () => {
         see();
         if (performance.now() - start < 1000) requestAnimationFrame(look); else done({ marked, frames });
       };
       requestAnimationFrame(look);
     });`,
    await driver.findElement(folder(name)),
  );

test("a folder scrolls to its oldest message, and the server finds a word deep inside it", { skip }, async () => {
  const letters = By.xpath('//section[@aria-label="Messages"]/ul/li[contains(., "Old letter")]');
  await inView("Mail", async () => {
    // Never opened before: placeholders stand in until the first messages are there.
    const { marked, frames } = await clickFolder(OLD);
    assert.ok(marked && frames[0].placeholders > 0, JSON.stringify(frames[0]));
    assert.ok(frames.every(({ rows, placeholders }) => rows + placeholders > 0), JSON.stringify(frames));
    assert.equal(frames.at(-1).placeholders, 0);
    await waitFor(async () => (await driver.findElements(letters)).length >= 100, 30_000);
    // Each step to the end brings more rows, the last ones from a later round of the first sync.
    await waitFor(async () => {
      await driver.executeScript("const list = document.querySelector('section.list'); list.scrollTop = list.scrollHeight");
      return (await driver.findElements(letters)).length === OLD_COUNT;
    }, 60_000);
  });
  await driver.findElement(By.css(".top-bar input")).sendKeys(HIDDEN.toLowerCase());
  const hit = By.xpath('//*[@id="command-results"]/li[@role="option"][contains(., "Old letter 1")]');
  await waitFor(until.elementLocated(hit), 15_000);
  await driver.findElement(hit).click();
  await inView("Mail", () => waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === "Old letter 1"));
});

test("a click on a folder marks it at once, and one opened before shows its messages without waiting", { skip }, async () => {
  await inView("Mail", async () => {
    for (const [from, to] of [[OLD, "Inbox"], ["Inbox", OLD]]) {
      await clickFolder(from);
      await waitFor(async () => (await driver.findElements(By.css("section.list > ul:not(.skeleton) > li"))).length > 0);
      const { marked, frames } = await clickFolder(to);
      assert.ok(marked, `${to} is not marked`);
      assert.ok(frames.length > 5 && frames.every(({ rows }) => rows > 0), `${from} to ${to}: ${JSON.stringify(frames)}`);
    }
  });
});

/** Opens the folder's context menu and picks the item with this label. */
async function folderMenu(name, label) {
  await driver.actions().contextClick(await driver.wait(until.elementLocated(folder(name)), 15_000, `no folder ${name}`)).perform();
  await pickItem(label);
}

const field = (label) => driver.wait(until.elementLocated(By.xpath(`//dialog[@open]//label[contains(normalize-space(text()[1]), "${label}")]/*[self::input or self::select]`)), 5_000, `no field ${label}`);
const press = (label) => driver.findElement(By.xpath(`//dialog[@open]//button[normalize-space(.)="${label}"]`)).click();
const dialogCloses = () => waitFor(async () => (await driver.findElements(By.css("dialog[open]"))).length === 0);
const choose = async (label, option) => (await field(label)).findElement(By.xpath(`./option[normalize-space(translate(., "\u00a0", " "))="${option}"]`)).click();

/** Where a folder is on the server: its parent's name, or null at the top; undefined if it is not there. */
async function parentOf(name) {
  const [{ list }] = await jmap([["Mailbox/get", { properties: ["name", "parentId"] }]]);
  const found = list.find((m) => m.name === name);
  return found && (list.find((m) => m.id === found.parentId)?.name ?? null);
}

test("a folder is created, renamed and moved, and deleted through the trash", { skip }, async () => {
  const [first, second] = [`Trips ${Date.now()}`, `Journeys ${Date.now()}`];
  const trash = await folderName("trash");
  const isAt = (name, parent) => driver.wait(async () => (await parentOf(name)) === parent, 10_000, `${name} is not in ${parent}`);
  await inView("Mail", async () => {
    await folderMenu("Inbox", "New folder …");
    await set(await field("Name"), first);
    await press("Create");
    await dialogCloses();
    await isAt(first, null);

    await folderMenu(first, "Rename or move …");
    await set(await field("Name"), second);
    await choose("Inside", OLD);
    await press("Save");
    await dialogCloses();
    await isAt(second, OLD);

    // It shows inside its new parent, which starts closed.
    await driver.wait(until.elementLocated(By.css(`button[aria-label="Show the subfolders of ${OLD}"]`)), 15_000).click();
    await folderMenu(second, "Delete folder …");
    await press("Delete");
    await dialogCloses();
    await isAt(second, trash);
    await driver.wait(until.elementLocated(By.css(`button[aria-label="Show the subfolders of ${trash}"]`)), 15_000).click();
    await folderMenu(second, "Delete folder …");
    await press("Delete for good");
    await dialogCloses();
    await isAt(second, undefined);
    await waitFor(async () => (await driver.findElements(folder(second))).length === 0);

    // The mailbox keeps its own folders.
    await driver.actions().contextClick(await driver.findElement(folder("Inbox"))).perform();
    await driver.wait(until.elementLocated(By.css('[role="menu"]')), 5_000);
    assert.equal((await driver.findElements(By.css('[role="menu"] button[aria-label="Delete folder …"]'))).length, 0);
    await driver.actions().sendKeys(Key.ESCAPE).perform();
  });
});

/** Sends a message to the test account the way a mail server gets one, so that its rules run. */
async function send(subject) {
  const [{ list }, { list: identities }] = await jmap([["Mailbox/get", {}], ["Identity/get", {}]], ["mail", "submission"]);
  const [email, submission] = await jmap(
    [
      ["Email/set", { create: { m: {
        mailboxIds: { [list.find((m) => m.role === "sent").id]: true },
        from: [{ email: USER }], to: [{ email: USER }], subject,
        textBody: [{ partId: "1", type: "text/plain" }], bodyValues: { 1: { value: "On its way" } },
      } } }],
      ["EmailSubmission/set", { create: { s: { emailId: "#m", identityId: identities[0].id } } }],
    ],
    ["mail", "submission"],
  );
  assert.ok(email.created?.m && submission.created?.s, JSON.stringify([email, submission]));
}

test("a rule sorts mail as it arrives, next to a script from elsewhere, and leaves that one behind", { skip }, async () => {
  const word = `Offer "${Date.now()}"`;
  const scripts = async () => (await jmap([["SieveScript/get", {}]], ["sieve"]))[0].list;
  const foreign = 'require ["imap4flags"];\nif header :contains "subject" "starred" { addflag "\\\\Flagged"; }\n';
  const blobId = await upload(foreign, "application/sieve");
  const [made] = await jmap([["SieveScript/set", { create: { s: { name: "mine", blobId } }, onSuccessActivateScript: "#s" }]], ["sieve"]);
  assert.ok(made.created?.s, JSON.stringify(made));
  const rule = By.xpath(`//dialog[@open]//li[contains(., '${word}')]`);

  await inView("Mail", async () => {
    await folderMenu("Inbox", "Rules for incoming mail …");
    await waitFor(until.elementLocated(By.xpath('//dialog[@open]//p[contains(., "cannot show")]')));
    await press("New rule");
    await press("Save");
    await waitFor(until.elementLocated(By.css('dialog[open] [role="alert"]')));
    await set(await field("Subject contains"), word);
    await choose("Move to", "Archive");
    await driver.findElement(By.css('dialog[open] input[type="checkbox"]')).click();
    await watchFor("No rules yet.");
    await press("Save");
    await waitFor(until.elementLocated(rule));
    await waitFor(async () => (await driver.findElement(rule).findElement(By.xpath('.//button[normalize-space(.)="Delete"]'))).isEnabled());
    assert.equal(await shown(), false, "said that there are no rules after saving one");
    await press("Close");
  });

  await send(`${word} for you`);
  await reaches(`${word} for you`, "sent,archive").catch(() => reaches(`${word} for you`, "archive,sent"));
  const starred = `starred ${Date.now()}`;
  await send(starred);
  const arrived = async (subject, role) => {
    const [{ list: boxes }, , { list }] = await jmap([
      ["Mailbox/get", { properties: ["role"] }],
      ["Email/query", { filter: { subject } }],
      ["Email/get", { "#ids": { resultOf: "1", name: "Email/query", path: "/ids" }, properties: ["mailboxIds", "keywords"] }],
    ]);
    return list.find((e) => boxes.some((b) => b.role === role && e.mailboxIds[b.id]))?.keywords;
  };
  await driver.wait(async () => (await arrived(starred, "inbox"))?.$flagged, 15_000, "the other script no longer runs");
  assert.ok((await arrived(`${word} for you`, "archive"))?.$seen, "not marked as read");

  await inView("Mail", async () => {
    await folderMenu("Inbox", "Rules for incoming mail …");
    await waitFor(until.elementLocated(rule));
    await driver.findElement(rule).findElement(By.xpath('.//button[normalize-space(.)="Delete"]')).click();
    await waitFor(async () => (await driver.findElements(rule)).length === 0);
    await press("Close");
  });
  const left = await scripts();
  assert.deepEqual(left.filter((s) => s.isActive || s.name === "dockpost").map((s) => s.name), ["mine"]);
  await jmap([["SieveScript/set", { onSuccessDeactivateScript: true }], ["SieveScript/set", { destroy: [left.find((s) => s.isActive).id] }]], ["sieve"]);
});

test("Print shows the message with its subject, people and date in a window of its own", { skip }, async () => {
  const subject = `For the wall ${Date.now()}`;
  await deliver({ subject, html: "<p>Hang me up</p>", cc: [{ email: "copy@example.com" }] });
  const main = await driver.getWindowHandle();
  await inView("Mail", async () => {
    await driver.findElement(folder("Inbox")).click();
    const message = await driver.wait(until.elementLocated(row(subject)), 30_000);
    assert.ok(await atOnce(await message.findElement(By.css("button")), "click", 'article [aria-label="Loading the message …"]'), "no placeholder for the text");
    await openMessage(subject);
    await waitFor(until.elementLocated(By.xpath('//article//*[contains(., "copy@example.com")]')));
    await more("Print …");
  });
  await secondWindow("no print window");
  await driver.switchTo().window((await driver.getAllWindowHandles()).find((h) => h !== main));
  try {
    const page = await driver.wait(until.elementLocated(By.css("body")), 10_000);
    await driver.wait(async () => (await page.getText()).includes("Hang me up"), 10_000, "no message");
    assert.match(await page.getText(), new RegExp(`^${subject}\\s*From: Sam Sender <sam@example.org>\\s*To: ${USER}\\s*Cc: copy@example.com\\s*Date: .+\\s*Hang me up`));
    pressEscape(subject);
    await driver.wait(async () => (await driver.getAllWindowHandles()).length === 1, 5_000, "Escape leaves the print window open");
  } finally {
    if ((await driver.getAllWindowHandles()).length > 1) await driver.close();
    await driver.switchTo().window(main);
  }
});

test("the search finds a folder by its name", { skip }, async () => {
  await driver.actions().keyDown(Key.CONTROL).sendKeys("k").keyUp(Key.CONTROL).perform();
  await driver.wait(until.elementLocated(By.css('header.top-bar input[role="combobox"]')), 5_000).sendKeys("draft");
  await driver.wait(until.elementLocated(By.xpath(`//ul[@id="command-results"]//li[@role="option"][.//*[normalize-space(.)="Drafts"]][.//*[normalize-space(.)="${USER}"]]`)), 5_000, "no folder found");
  await driver.actions().sendKeys(Key.ESCAPE).perform();
});

// The last test: nothing is left to use after it.
test("a removed account is gone from the views and the badge at once", { skip }, async () => {
  await deliver({ subject: `Unread ${Date.now()}`, text: "Still here?" });
  const badge = By.css('nav.rail button[aria-label="Mail"] .badge');
  await driver.wait(until.elementLocated(badge), 30_000, "no unread badge");
  await inView("Mail", () => driver.findElement(folder("Inbox")).click());
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  for (let i = 0; i < 2; i++) {
    await driver.wait(until.elementLocated(By.xpath('//dialog[@open]//li//button[normalize-space(.)="Remove"]')), 5_000).click();
  }
  await driver.wait(async () => (await driver.findElements(badge)).length === 0, 5_000, "the badge still counts its mail");
  await driver.wait(async () => (await driver.findElements(By.css("dialog ul.accounts li"))).length === 0, 5_000);
  await driver.findElement(By.css('dialog[open] button[aria-label="Close"]')).click();
  await inView("Mail", async () => {
    assert.equal((await driver.findElements(folder("Inbox"))).length, 0);
    assert.equal((await driver.findElements(By.css('section.list > ul > li, [role="alert"]'))).length, 0);
  });
});
