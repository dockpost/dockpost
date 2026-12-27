// Against the server scripts/stalwart-test-server.sh starts; skipped unless DOCKPOST_E2E_STALWART is set.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { after, before, test } from "node:test";

import { Key } from "selenium-webdriver";

import { By, launch, until } from "./app.mjs";

const SERVER = "http://localhost:8080";
const USER = "jane@example.com";
const PASSWORD = process.env.DOCKPOST_STALWART_PASSWORD ?? "dockpost-test";
const SUBJECT = `Planning meeting ${Date.now()}`;
const TASK = `Water the plants ${Date.now()}`;
const PICKED = ["Übersicht.txt", "draft notes.txt"];
const skip = !process.env.DOCKPOST_E2E_STALWART && "needs DOCKPOST_E2E_STALWART and the Stalwart test server";

let app;
let driver;

/** One JMAP request as the test account. */
async function jmap(calls) {
  const auth = { Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}` };
  const session = await (await fetch(`${SERVER}/.well-known/jmap`, { headers: auth })).json();
  const account = session.primaryAccounts["urn:ietf:params:jmap:mail"];
  const response = await fetch(session.apiUrl, {
    method: "POST",
    headers: { ...auth, "Content-Type": "application/json" },
    body: JSON.stringify({
      using: ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
      methodCalls: calls.map(([name, args], i) => [name, { accountId: account, ...args }, String(i)]),
    }),
  });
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

/** Waits for `condition`; a timeout reports what the page shows instead. */
async function waitFor(condition, timeout = 10_000) {
  await driver.wait(condition, timeout).catch(async (error) => {
    const shown = await driver.executeScript("return document.body.textContent.replace(/\\s+/g, ' ')");
    throw new Error(`${error.name}: ${error.message}: ${shown}`);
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

/** Puts a message from someone else into the Inbox, with a text or an HTML body. */
/** Uploads `text` as a blob and returns its ID. */
async function upload(text) {
  const auth = { Authorization: `Basic ${Buffer.from(`${USER}:${PASSWORD}`).toString("base64")}` };
  const session = await (await fetch(`${SERVER}/.well-known/jmap`, { headers: auth })).json();
  const account = session.primaryAccounts["urn:ietf:params:jmap:mail"];
  const response = await fetch(session.uploadUrl.replace("{accountId}", account), {
    method: "POST",
    headers: { ...auth, "Content-Type": "text/plain" },
    body: text,
  });
  return (await response.json()).blobId;
}

async function deliver({ subject, text, html, attachment }) {
  const [{ list }] = await jmap([["Mailbox/get", {}]]);
  const inbox = list.find((m) => m.role === "inbox").id;
  const type = html ? "text/html" : "text/plain";
  const [created] = await jmap([
    [
      "Email/set",
      {
        create: {
          m: {
            mailboxIds: { [inbox]: true },
            from: [{ name: "Sam Sender", email: "sam@example.org" }],
            to: [{ email: USER }],
            subject,
            [html ? "htmlBody" : "textBody"]: [{ partId: "1", type }],
            bodyValues: { 1: { value: html ?? text } },
            ...(attachment && {
              attachments: [{ blobId: await upload(attachment.text), type: "text/plain", name: attachment.name, disposition: "attachment" }],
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

/** Addresses the message in `form` to the test account. Set, not typed: WebKitWebDriver loses Shift after a while, and with it the @. */
async function address(form, subject) {
  for (const [label, value] of [["To", USER], ["Subject", subject]]) {
    const input = await form.findElement(By.xpath(`.//label[span[normalize-space(.)="${label}"]]//input`));
    await driver.executeScript("arguments[0].value = arguments[1]; arguments[0].dispatchEvent(new Event('input', { bubbles: true }))", input, value);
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
  // What the file dialog would return.
  process.env.DOCKPOST_PICK_FILES = PICKED.map((name) => join(process.env.HOME, name)).join(":");
  for (const name of PICKED) writeFileSync(join(process.env.HOME, name), `content of ${name}`);
  app = await launch();
  driver = app.driver;
});

after(() => app?.close());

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

test("New window shows the message alone in a window of its own", { skip }, async () => {
  const main = await driver.getWindowHandle();
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//article//button[normalize-space(.)="New window"]')).click();
  });
  await driver.wait(async () => (await driver.getAllWindowHandles()).length === 2, 10_000, "no second window");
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

test("the top bar's search finds the message and opens it in the mail view", { skip }, async () => {
  // Away from the message first, so opening it is the search's doing.
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Archive"]]')).click();
    await waitFor(async () => (await driver.findElements(By.css("article h1"))).length === 0);
  });
  await driver.findElement(By.css('nav.rail button[aria-label="Tasks"]')).click();
  const search = await driver.findElement(By.css('header.top-bar input[role="combobox"]'));
  await search.click();
  await search.sendKeys(SUBJECT);
  const hit = By.xpath(`//ul[@id="command-results"]//li[@role="option"][contains(., "${SUBJECT}")]`);
  await driver.wait(until.elementLocated(hit), 10_000, "no search result");
  await driver.findElement(hit).click();
  await inView("Mail", async () => {
    await waitFor(async () => (await driver.findElement(By.css("article h1")).then((h) => h.getText()).catch(() => "")) === SUBJECT);
  });
});

test("Create event hands the message to the calendar, and the saved event shows in the week", { skip }, async () => {
  await inView("Mail", async () => {
    const action = await driver.wait(until.elementLocated(By.xpath('//article//button[normalize-space(.)="Create event"]')), 10_000, "no Create event");
    await action.click();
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
});

test("the account's tasks come over CalDAV: added, edited and completed on the server", { skip }, async () => {
  await inView("Tasks", async () => {
    const list = By.xpath(`//aside//button[.//span[contains(., "${USER}")]]`);
    await waitFor(until.elementLocated(list), 30_000);
    await driver.findElement(list).click();
    await driver.findElement(By.css("form.add input")).sendKeys(TASK, "\uE007");
    await onServer(TASK, false);

    const row = By.xpath(`//li[.//button[contains(@class, "title")][contains(., "${TASK}")]]`);
    await waitFor(until.elementLocated(row));
    await driver.findElement(row).findElement(By.css("button.title")).click();
    const title = await driver.wait(until.elementLocated(By.css("form.edit input.big")), 10_000);
    await title.sendKeys(" now");
    await driver.findElement(By.xpath('//form[contains(@class, "edit")]//button[normalize-space(.)="Save"]')).click();
    await onServer(`${TASK} now`, false);

    const edited = By.xpath(`//li[.//button[contains(@class, "title")][contains(., "${TASK} now")]]`);
    await waitFor(until.elementLocated(edited));
    await driver.findElement(edited).findElement(By.css('input[type="checkbox"]')).click();
    await onServer(`${TASK} now`, true);
  });
});

test("a folder's menu opens it and starts editing the folders", { skip }, async () => {
  await inView("Mail", async () => {
    const folder = (name) => By.xpath(`//nav//button[contains(@class, "folder")][.//span[@title="${name}"]]`);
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
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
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
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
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
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
    const form = await driver.wait(until.elementLocated(By.css("form.compose")), 10_000);
    await form.findElement(By.css(".editor")).sendKeys("written in two windows");
    await form.findElement(By.xpath('.//button[normalize-space(.)="New window"]')).click();
    await waitFor(async () => (await driver.findElements(By.css("form.compose"))).length === 0);
  });
  await driver.wait(async () => (await driver.getAllWindowHandles()).length === 2, 10_000, "no compose window");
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

test("Mark as unread marks the open message unread on the server, and Mark as read again", { skip }, async () => {
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//nav//button[contains(@class, "folder")][.//span[@title="Inbox"]]')).click();
    await waitFor(async () => (await listed()).length === 1, 30_000);
    await (await listed())[0].findElement(By.css("button")).click();
    await waitFor(async () => (await seenOfSeeded()) === true);
    await driver.wait(until.elementLocated(By.xpath('//article//button[normalize-space(.)="Mark as unread"]')), 10_000).click();
    await waitFor(async () => (await seenOfSeeded()) === false);
    await driver.wait(until.elementLocated(By.xpath('//article//button[normalize-space(.)="Mark as read"]')), 10_000).click();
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
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
    const from = await driver.wait(until.elementLocated(By.css("form.compose select")), 10_000);
    await waitFor(async () => (await from.findElement(By.css("option:checked")).getText().catch(() => "")) === USER);
    await driver.findElement(By.xpath('//form//button[normalize-space(.)="Discard"]')).click();
  });
});

test("a formatted message goes out with an HTML body and its plain-text alternative", { skip }, async () => {
  const subject = `Formatted ${Date.now()}`;
  await inView("Mail", async () => {
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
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
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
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

test("an attachment is saved to the downloads folder", { skip }, async () => {
  const subject = `With a file ${Date.now()}`;
  const name = `notes-${Date.now()}.txt`;
  await deliver({ subject, text: "See the file.", attachment: { name, text: "the notes" } });
  await inView("Mail", async () => {
    const row = By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]//button`);
    await waitFor(until.elementLocated(row), 30_000);
    await driver.findElement(row).click();
    const file = By.xpath(`//section[@aria-label="Attachments"]//button[contains(., "${name}")]`);
    await driver.wait(until.elementLocated(file), 10_000, "no attachment shown").click();
    await waitFor(until.elementLocated(By.xpath(`//*[@role="status"][contains(., "Saved to Downloads as ${name}")]`)));
  });
  assert.equal(readFileSync(join(process.env.HOME, "Downloads", name), "utf8"), "the notes");
});
