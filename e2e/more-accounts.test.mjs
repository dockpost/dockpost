// Two accounts in one app, and what the mail view keeps for the user. Against the server
// scripts/stalwart-test-server.sh starts; skipped unless DOCKPOST_E2E_STALWART is set.
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { after, before, test } from "node:test";

import { Key } from "selenium-webdriver";

import { By, launch, until } from "./app.mjs";

const SERVER = "http://localhost:8080";
const [JANE, SAM] = ["jane@example.com", "sam@example.com"];
const PASSWORD = process.env.DOCKPOST_STALWART_PASSWORD ?? "dockpost-test";
const skip = !process.env.DOCKPOST_E2E_STALWART && "needs DOCKPOST_E2E_STALWART and the Stalwart test server";

const run = Date.now();
/** Newest first, the accounts in turns. */
const MAIL = [
  { user: JANE, subject: `To Jane 1 ${run}` },
  { user: SAM, subject: `To Sam 1 ${run}` },
  { user: JANE, subject: `To Jane 2 ${run}` },
  { user: SAM, subject: `To Sam 2 ${run}` },
];

let app;
let driver;

async function jmap(user, calls) {
  const auth = { Authorization: `Basic ${Buffer.from(`${user}:${PASSWORD}`).toString("base64")}` };
  const session = await (await fetch(`${SERVER}/.well-known/jmap`, { headers: auth })).json();
  const accountId = session.primaryAccounts["urn:ietf:params:jmap:mail"];
  const body = JSON.stringify({ using: ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], methodCalls: calls.map(([name, args], i) => [name, { accountId, ...args }, String(i)]) });
  const response = await fetch(session.apiUrl, { method: "POST", headers: { ...auth, "Content-Type": "application/json" }, body });
  assert.ok(response.ok, `JMAP answered ${response.status}`);
  return (await response.json()).methodResponses.map(([, result]) => result);
}

/** The role of the folder a message is in on its server. */
async function roleOf({ user, subject }) {
  const [{ list: boxes }, , { list }] = await jmap(user, [
    ["Mailbox/get", { properties: ["role"] }],
    ["Email/query", { filter: { subject } }],
    ["Email/get", { "#ids": { resultOf: "1", name: "Email/query", path: "/ids" }, properties: ["mailboxIds"] }],
  ]);
  return list.flatMap((e) => Object.keys(e.mailboxIds).map((id) => boxes.find((b) => b.id === id)?.role)).join();
}
const reaches = (mail, role) => driver.wait(async () => (await roleOf(mail)) === role, 15_000, `${mail.subject} is not in ${role}`);

async function inView(name, act) {
  await driver.findElement(By.css(`nav.rail button[aria-label="${name}"]`)).click();
  await driver.switchTo().frame(await driver.wait(until.elementLocated(By.css(`iframe[title="${name}"]`)), 10_000));
  try {
    await act();
  } finally {
    await driver.switchTo().defaultContent();
  }
}

/** For looking at: a picture of the window, if SHOTS names a folder for it. */
async function snap(name) {
  if (process.env.SHOTS) writeFileSync(join(process.env.SHOTS, `${name}.png`), await driver.takeScreenshot(), "base64");
}

const button = (label) => By.xpath(`//button[normalize-space(.)="${label}"]`);
const all = By.xpath('//nav//button[contains(@class, "folder")][.//*[normalize-space(.)="All inboxes"]]');
const row = (subject) => By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${subject}")]`);
const found = (locator, message, timeout = 10_000) => driver.wait(until.elementLocated(locator), timeout, message);
const gone = (locator, message) => driver.wait(async () => (await driver.findElements(locator)).length === 0, 10_000, message);
/** The subjects of this run's messages in the order they show. */
const order = () =>
  driver.executeScript("return [...document.querySelectorAll('section[aria-label=\"Messages\"] li .subject')].map((e) => e.textContent).filter((s) => s.endsWith(arguments[0]))", String(run));
/** Set, not typed: WebKitWebDriver loses keys after a while. */
const set = (input, value) =>
  driver.executeScript("arguments[0].value = arguments[1]; arguments[0].dispatchEvent(new Event('input', { bubbles: true }))", input, value);

async function addAccount(user, count) {
  if (count > 1) await found(button("Add an account"), "no way to add another").click();
  const form = await found(By.css("dialog[open] form"));
  await (await found(By.css('dialog[open] input[autocomplete="email"]'))).sendKeys(SERVER);
  await form.findElement(By.css("button.primary")).click();
  await found(By.css("dialog[open] p.found"), "the server is not found", 20_000);
  for (const radio of await driver.findElements(By.css('dialog[open] input[type="radio"][value="password"]'))) await radio.click();
  await driver.findElement(By.css('dialog[open] input[autocomplete="username"]')).sendKeys(user);
  await driver.findElement(By.css('dialog[open] input[type="password"]')).sendKeys(PASSWORD);
  await driver.findElement(By.css("dialog[open] form button.primary")).click();
  await driver.wait(async () => (await driver.findElements(By.css("dialog ul.accounts > li"))).length === count, 20_000, `${user} is not added`);
}

before(async () => {
  if (skip) return;
  for (const user of [JANE, SAM]) {
    const [{ list }] = await jmap(user, [["Mailbox/get", {}]]);
    const inbox = list.find((m) => m.role === "inbox").id;
    if (!list.some((m) => m.role === "archive")) await jmap(user, [["Mailbox/set", { create: { a: { name: "Archive", role: "archive" } } }]]);
    const create = Object.fromEntries(
      MAIL.map((mail, i) => [mail, i]).filter(([mail]) => mail.user === user).map(([{ subject }, i]) => [
        `m${i}`,
        {
          mailboxIds: { [inbox]: true },
          from: [{ name: "Alex Example", email: "alex@example.com" }],
          to: [{ email: user }],
          subject,
          // Above what other tests left behind.
          receivedAt: new Date(run + (9 - i) * 3_600_000).toISOString().replace(/\.\d+/, ""),
          textBody: [{ partId: "1", type: "text/plain" }],
          bodyValues: { 1: { value: `Body of ${subject}` } },
        },
      ]),
    );
    const [{ notCreated }] = await jmap(user, [["Email/set", { create }]]);
    assert.ok(!notCreated, JSON.stringify(notCreated));
  }
  app = await launch();
  driver = app.driver;
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  await addAccount(JANE, 1);
  await addAccount(SAM, 2);
  await driver.findElement(By.css('dialog[open] button[aria-label="Close"]')).click();
});

after(() => app?.close());

test("all inboxes are one list that names each message's account, and comes back at the next start", { skip }, async () => {
  await inView("Mail", async () => {
    await found(all, "no joined inbox", 30_000).click();
    await driver.wait(async () => (await order()).length === MAIL.length, 30_000, "not all messages show");
    assert.deepEqual(await order(), MAIL.map((m) => m.subject));
    for (const { user, subject } of MAIL) assert.equal(await driver.findElement(row(subject)).findElement(By.css(".place")).getProperty("textContent"), user);
    await snap("all-inboxes");
  });
  await driver.navigate().refresh();
  await found(By.css('nav.rail button[aria-label="Mail"]'), "the window does not come back", 20_000);
  await inView("Mail", async () => {
    await driver.wait(async () => (await driver.findElement(all).getAttribute("class").catch(() => ""))?.includes("active"), 15_000, "another folder opened");
    await driver.wait(async () => (await order()).length === MAIL.length, 15_000, "not all messages show again");
  });
});

test("messages of two accounts go to the archive of each, and one Undo brings them back", { skip }, async () => {
  const [jane, sam] = MAIL;
  await inView("Mail", async () => {
    const pick = async ({ subject }) =>
      driver.executeScript("arguments[0].dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))", await driver.findElement(row(subject)).findElement(By.css(".subject")));
    await pick(jane);
    await pick(sam);
    await found(By.css('.picked[aria-label="2 messages selected"]'), "not both are picked");
    await driver.findElement(By.css("#more")).click();
    assert.equal(await (await found(By.css('[role="menu"] button[aria-label^="Move to folder"]'))).isEnabled(), false, "offers one account's folders for both");
    await snap("two-accounts-menu");
    await driver.actions().sendKeys(Key.ESCAPE).perform();
    await driver.findElement(By.css('.picked button[aria-label="Archive"]')).click();
    const undo = await found(button("Undo"), "no Undo");
    await gone(row(jane.subject), "still in the list");
    await reaches(jane, "archive");
    await reaches(sam, "archive");
    assert.equal(await roleOf(MAIL[2]), "inbox", "another message went too");
    await undo.click();
    await reaches(jane, "inbox");
    await reaches(sam, "inbox");
    await driver.wait(async () => (await order()).join() === MAIL.map((m) => m.subject).join(), 10_000, "not back in their places");
  });
});

test("an answer goes out from the account that got the message, and opening it marks only that one", { skip }, async () => {
  const mail = MAIL[1];
  await inView("Mail", async () => {
    await driver.actions().sendKeys(Key.ESCAPE).perform();
    await driver.findElement(row(mail.subject)).findElement(By.css("button")).click();
    await driver.wait(async () => (await driver.findElement(By.css("article h1")).getText().catch(() => "")) === mail.subject, 10_000, "does not open");
    await found(By.css('article iframe[title="Message body"]'), "no text");
    await gone(By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${mail.subject}")]//*[contains(@class, "dot")]`), "still unread");
    assert.equal((await driver.findElements(By.xpath(`//section[@aria-label="Messages"]//li[contains(., "${run}")]//*[contains(@class, "dot")]`))).length, MAIL.length - 1);
    await driver.findElement(button("Reply")).click();
    const from = await found(By.css("form.compose select"), "no form");
    await driver.wait(async () => (await from.findElement(By.css("option:checked")).getText().catch(() => "")) === SAM, 5_000, "from another account");
    await driver.findElement(button("Discard")).click();
    await gone(By.css("form.compose"), "the form stays");
  });
});

test("all inboxes are marked as read together, and one Undo takes that back", { skip }, async () => {
  const count = () => driver.executeScript("return Number(arguments[0].querySelector('.count')?.textContent ?? 0)", driver.findElement(all));
  const unread = async () => {
    const [[{ list: jane }], [{ list: sam }]] = await Promise.all([JANE, SAM].map((user) => jmap(user, [["Mailbox/get", { properties: ["role", "unreadEmails"] }]])));
    return [jane, sam].map((list) => list.find((m) => m.role === "inbox").unreadEmails);
  };
  await inView("Mail", async () => {
    const [before, server] = [await count(), await unread()];
    assert.ok(server.every((n) => n > 0), "both inboxes have unread messages");
    await driver.executeScript("arguments[0].dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 150, clientY: 160 }))", await driver.findElement(all));
    await (await found(By.css('[role="menu"] button[aria-label="Mark folder as read"]'), "not in the menu")).click();
    await driver.wait(async () => (await count()) === 0, 2_000, "the number stays");
    await driver.wait(async () => (await unread()).join() === "0,0", 15_000, "a server was not told");
    await (await found(button("Undo"), "no Undo")).click();
    await driver.wait(async () => (await unread()).join() === server.join(), 15_000, "not all are unread again");
    await driver.wait(async () => (await count()) === before, 10_000, "the number is not back");
  });
});

test("a text is kept as a template, put into another message, renamed and deleted", { skip }, async () => {
  const name = `Directions ${run}`;
  const write = async () => {
    await driver.findElement(By.xpath('//nav//button[normalize-space(.)="New message"]')).click();
    return found(By.css("form.compose .editor"), "no form");
  };
  const discard = async () => {
    await driver.findElement(button("Discard")).click();
    await gone(By.css("form.compose"), "the form stays");
  };
  const subject = () => driver.findElement(By.xpath('//form//label[span[normalize-space(.)="Subject"]]/input'));
  const open = async () => {
    await driver.findElement(button("Templates")).click();
    await found(By.css("dialog[open]"), "no templates");
  };
  await inView("Mail", async () => {
    await (await write()).click();
    await driver.executeScript("document.execCommand('insertHTML', false, '<div>Take the <b>second</b> street.</div><div>See you</div>')");
    await set(await subject(), name);
    await open();
    await snap("template-new");
    await driver.findElement(By.xpath('//dialog[@open]//button[normalize-space(.)="Save"]')).click();
    await gone(By.css("dialog[open]"), "not saved");
    await discard();

    const editor = await write();
    await open();
    await (await found(By.xpath(`//dialog[@open]//button[normalize-space(.)="${name}"]`), "not kept")).click();
    await gone(By.css("dialog[open]"), "the dialog stays");
    assert.match(await driver.executeScript("return arguments[0].innerHTML", editor), /Take the <b>second<\/b> street\..*See you/);
    assert.equal(await (await subject()).getAttribute("value"), name);

    await open();
    await (await found(By.css(`dialog[open] button[aria-label="Rename ${name}"]`), "nothing to rename")).click();
    await set(await found(By.css("dialog[open] li input")), "The way");
    await driver.findElement(By.css("dialog[open] li form button")).click();
    await (await found(By.css('dialog[open] button[aria-label="Delete The way"]'), "not renamed")).click();
    await (await found(By.xpath('//dialog[@open]//button[normalize-space(.)="Undo"]'), "no Undo")).click();
    await (await found(By.css('dialog[open] button[aria-label="Delete The way"]'), "not back")).click();
    await gone(By.css("dialog[open] li"), "not deleted");
    await driver.findElement(By.xpath('//dialog[@open]//button[normalize-space(.)="Close"]')).click();
    await discard();
  });
});
