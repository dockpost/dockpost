// The add-on store and the registry behind it, served from this process: listing, install,
// updates with and without a question, a package that does not match its entry, and a revoked key.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { after, before, test } from "node:test";

import { Key } from "selenium-webdriver";

import { By, byText, fixtures, launch, until } from "./app.mjs";

let app;
let driver;
let server;
/** Whether the registry lists 1.2.0 yet, an update that asks for nothing new. */
let plain = false;
const requested = [];

/** A key as `dockpost-package keygen` prints it, quoted for addon.toml. */
const key = (name) => readFileSync(`${fixtures}/${name}.pub`, "utf8").trim().replaceAll('"', "");

/** The index the app reads: Notes 1.0.0, a verified 1.1.0 that asks to change tasks, and a 2.0.0 for a newer Dockpost. */
function index(base) {
  const entry = (name, more = {}) => ({
    ...JSON.parse(readFileSync(`${fixtures}/${name}.release.json`, "utf8")),
    url: `${base}/${name}.zip`,
    ...more,
  });
  const notes = { id: "org.example.notes", name: "Notes", description: "Notes for the e2e tests.", key: key("author"), source: base };
  const page = {
    author: "Example Authors",
    category: "view",
    color: "#23805a",
    icon: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 4h16v16H4z"/></svg>',
    highlights: ["Keeps your notes"],
    screenshots: [{ light: "media/notes.png" }],
  };
  const versions = [
    entry("signed"),
    entry("update", { verified: true, changes: ["Changes tasks too"] }),
    ...(plain ? [entry("plain")] : []),
    entry("update", { version: "2.0.0", requires: ["tasks.store ^99"] }),
  ];
  return {
    addons: [
      { ...notes, ...page, versions },
      { ...notes, id: "org.example.later", name: "Later", versions: [entry("signed", { requires: ["tasks.store ^99"] })] },
      // Points at a real package, but its checksum is not that package's.
      { ...notes, id: "org.example.broken", name: "Broken", versions: [entry("signed", { sha256: "0".repeat(64) })] },
    ],
    revokedKeys: [key("other")],
  };
}

const openStore = () => driver.findElement(By.css('nav.rail button[title="Add-ons"]')).click();

before(async () => {
  server = createServer((request, response) => {
    requested.push(request.url);
    if (request.url === "/index.json") {
      response.setHeader("Content-Type", "application/json");
      response.end(JSON.stringify(index(`http://127.0.0.1:${server.address().port}`)));
    } else {
      try {
        const image = new URL("../crates/dockpost-app/icons/icon.png", import.meta.url);
        response.end(readFileSync(request.url === "/media/notes.png" ? image : `${fixtures}${request.url}`));
      } catch {
        response.statusCode = 404;
        response.end();
      }
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  process.env.DOCKPOST_REGISTRY = `http://127.0.0.1:${server.address().port}/index.json`;
  app = await launch();
  driver = app.driver;
  await openStore();
  await row("Notes");
});

after(async () => {
  await app?.close();
  server?.close();
});

const row = (name) => driver.wait(until.elementLocated(By.xpath(`//aside//li[.//span[contains(@class, "name") and .="${name}"]]`)), 10_000);
const consent = () => driver.wait(until.elementLocated(By.css(".consent[open]")), 10_000);
const page = () => driver.findElement(By.css(".store .details"));
const text = (locate, pattern) =>
  driver.wait(async () => pattern.test(await (await locate()).getText().catch(() => "")), 10_000, `never matched ${pattern}`);
const groupOf = async (name) => (await row(name)).findElement(By.xpath("./parent::ul/preceding-sibling::div[1]")).getText();
const open = async (name) => (await row(name)).findElement(By.css("button.open")).click();

test("a listed add-on has a page with its picture, author, news and access", async () => {
  await open("Notes");
  await text(page, /by Example Authors · View · 1\.1\.0/);
  await text(page, /Verified/);
  await text(page, /Keeps your notes/);
  await driver.wait(() => driver.executeScript("return document.querySelector('img.shot')?.naturalWidth > 0"), 10_000);
  const icon = await (await row("Notes")).findElement(By.css(".tile .icon"));
  assert.match(await driver.executeScript("return arguments[0].style.getPropertyValue('--icon')", icon), /^url\("data:image\/svg\+xml/);
  await driver.findElement(By.xpath('//nav[@class and contains(@class, "pages")]/button[.="What\'s new"]')).click();
  await text(page, /Changes tasks too/);
  await driver.findElement(By.xpath('//nav[contains(@class, "pages")]/button[.="Access"]')).click();
  await text(page, /Change your tasks/);
});

test("the search narrows the list", async () => {
  const find = await driver.findElement(By.css(".store input.find"));
  await find.sendKeys("brok");
  await driver.wait(async () => (await driver.findElements(By.css(".store aside li"))).length === 1, 5_000);
  await find.sendKeys(Key.BACK_SPACE, Key.BACK_SPACE, Key.BACK_SPACE, Key.BACK_SPACE);
  await row("Notes");
});

test("an add-on only a newer Dockpost can run says so instead of offering to install", async () => {
  assert.equal((await (await row("Later")).findElements(By.css("button"))).length, 1);
  await open("Later");
  await text(page, /Needs a newer Dockpost/);
  assert.equal((await driver.findElements(By.css(".store .actions button"))).length, 0);
});

test("after installing 1.0.0 from a file, the store offers the update and counts it", async () => {
  await driver.findElement(By.css('.store input[type="file"]')).sendKeys(`${fixtures}/signed.zip`);
  const question = await consent();
  assert.equal((await question.findElements(By.css(".tile"))).length, 0, "a file can use any listed id, so it does not get the listing's icon");
  await question.findElement(By.css("button.primary")).click();
  await byText(driver, "Notes 1.0.0 installed");
  await driver.wait(async () => /^Updates \(1\)/.test(await groupOf("Notes")), 10_000);
  await text(page, /1\.0\.0 installed, 1\.1\.0 available/);
  await driver.wait(until.elementLocated(By.css('nav.rail button[title="Add-ons"] .badge')), 10_000);
  assert.equal((await driver.findElements(By.css(".store .actions .remove"))).length, 1, "it can still be removed");
});

test("Update all asks before an update that asks for more, and Cancel keeps 1.0.0", async () => {
  await driver.findElement(By.css(".store button.all")).click();
  const question = await consent();
  assert.match(await question.getText(), /Update from 1\.0\.0 to 1\.1\.0/);
  assert.match(await question.getText(), /Change your tasks new/);
  assert.match(await question.getText(), /^Update Notes/);
  assert.equal(await driver.executeScript("return document.activeElement.textContent"), "Cancel");
  await question.findElement(By.xpath('.//button[normalize-space(.)="Cancel"]')).click();
  await text(page, /1\.0\.0 installed/);
});

test("agreeing installs the update from the registry", async () => {
  // The row may be drawn anew in another group between finding it and the click.
  const update = async () => (await row("Notes")).findElement(By.css("button.small")).click();
  await driver.wait(() => update().then(() => true, () => false), 10_000);
  await (await consent()).findElement(By.css("button.primary")).click();
  await byText(driver, "Notes 1.1.0 installed");
  await driver.wait(async () => (await groupOf("Notes")) === "Installed", 10_000);
  await driver.wait(async () => !(await driver.findElements(By.css('nav.rail button[title="Add-ons"] .badge'))).length, 10_000);
});

test("Update all installs an update that asks for nothing new at once", async () => {
  plain = true;
  await driver.findElement(By.css('nav.rail button[aria-label="Notes"]')).click();
  await driver.wait(async () => !(await driver.findElements(By.css(".store"))).length, 5_000);
  await openStore();
  await driver.wait(until.elementLocated(By.css(".store button.all")), 10_000).click();
  await byText(driver, "Add-ons updated: 1");
  await open("Notes");
  await text(page, /1\.2\.0 installed/);
  assert.equal((await driver.findElements(By.css(".consent[open]"))).length, 0);
});

test("a download that does not match its entry is refused", async () => {
  await (await row("Broken")).findElement(By.css("button.small")).click();
  await byText(driver, "its checksum differs");
  assert.equal((await driver.findElements(By.css(".consent[open]"))).length, 0);
});

test("a package signed by a revoked key is refused, even from a file", async () => {
  await driver.findElement(By.css('.store input[type="file"]')).sendKeys(`${fixtures}/other-key.zip`);
  await byText(driver, "its author's key was revoked");
});

test("a narrow window shows the list or a page, with a way back", async () => {
  await driver.manage().window().setRect({ width: 620, height: 700 });
  const list = await driver.findElement(By.css(".store aside"));
  const back = await driver.findElement(By.css(".store .narrow"));
  await driver.wait(() => back.isDisplayed(), 5_000);
  assert.equal(await list.isDisplayed(), false);
  await back.click();
  await driver.wait(() => list.isDisplayed(), 5_000);
  await open("Notes");
  await driver.wait(() => back.isDisplayed(), 5_000);
});

test("only the registry was asked, nothing at the author's source", () => {
  assert.deepEqual([...new Set(requested)].sort(), ["/index.json", "/media/notes.png", "/plain.zip", "/signed.zip", "/update.zip"]);
});
