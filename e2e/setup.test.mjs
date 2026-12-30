// The first-run setup: its steps, the add-ons step without a registry, stepping aside for
// the accounts sheet, and not coming back once finished.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { By, launch, until } from "./app.mjs";

let app;
let driver;

before(async () => {
  // Nothing listens here: the registry is unreachable, as on a first start offline.
  process.env.DOCKPOST_REGISTRY = "http://127.0.0.1:9/index.json";
  app = await launch({ setup: true });
  driver = app.driver;
});

after(async () => {
  await app?.close();
});

const title = async () => (await driver.findElement(By.css("dialog.setup[open] h2"))).getText();
const next = async () => (await driver.findElement(By.css("dialog.setup[open] button.next"))).click();
const open = (selector) => driver.wait(until.elementLocated(By.css(`${selector}[open]`)), 10_000);

test("a first start walks through the setup, and the store and the accounts step return to it", async () => {
  await open("dialog.setup");
  assert.equal(await title(), "Welcome to Dockpost");
  await driver.findElement(By.css("dialog.setup select"));
  await next();
  assert.equal(await title(), "Updates");
  await next();
  assert.equal(await title(), "Add-ons");
  const setupText = async () => (await driver.findElement(By.css("dialog.setup[open]"))).getText();
  await driver.wait(async () => (await setupText()).includes("can't be reached"), 10_000, "no offline note");
  await driver.findElement(By.xpath('//dialog[contains(@class,"setup")]//button[normalize-space(.)="Try again"]')).click();
  await driver.wait(async () => (await setupText()).includes("can't be reached"), 10_000, "the retry hid the note");
  await driver.findElement(By.xpath('//dialog[contains(@class,"setup")]//button[normalize-space(.)="Browse add-ons"]')).click();
  await driver.wait(until.elementLocated(By.css(".store")), 5_000);
  assert.equal((await driver.findElements(By.css("dialog.setup[open]"))).length, 0);
  await driver.findElement(By.xpath('//aside//button[contains(., "Back to the setup")]')).click();
  await open("dialog.setup");
  assert.equal(await title(), "Add-ons");
  await next();
  assert.equal(await title(), "Your accounts");

  await driver.findElement(By.xpath('//dialog[contains(@class,"setup")]//button[normalize-space(.)="Add an account"]')).click();
  await open('dialog[aria-labelledby="add-account-title"]');
  assert.equal((await driver.findElements(By.css("dialog.setup[open]"))).length, 0);
  const escape = () => driver.actions().sendKeys("").perform();
  await escape();
  await open('dialog[aria-labelledby="accounts-title"]');
  await escape();
  await open("dialog.setup");
  assert.equal(await title(), "Your accounts");

  await driver.findElement(By.xpath('//dialog[contains(@class,"setup")]//button[normalize-space(.)="Start using Dockpost"]')).click();
  await driver.wait(async () => !(await driver.findElements(By.css("dialog.setup[open]"))).length, 5_000);
  assert.equal(await driver.executeScript('return localStorage.getItem("dockpost.setup")'), "done");
});

test("a click outside Settings closes it", async () => {
  await driver.findElement(By.css('header.top-bar button[aria-label="Settings"]')).click();
  await open('dialog[aria-labelledby="settings-title"]');
  // The top left corner is backdrop, outside the centred dialog.
  await driver.actions().move({ x: 5, y: 5, origin: "viewport" }).click().perform();
  await driver.wait(async () => !(await driver.findElements(By.css('dialog[aria-labelledby="settings-title"][open]'))).length, 5_000, "Settings stays open");
});

test("a language chosen in the settings shows at once, and the system's comes back", async () => {
  await driver.findElement(By.css('header.top-bar button[aria-label="Settings"]')).click();
  await open('dialog[aria-labelledby="settings-title"]');
  const heading = async () => (await driver.findElement(By.id("settings-title"))).getText();
  const choose = async (tag) => (await driver.findElement(By.css(`dialog[aria-labelledby="settings-title"] option[value="${tag}"]`))).click();
  await choose("fr");
  await driver.wait(async () => (await heading()) === "Paramètres", 5_000, "Settings stays in English");
  await choose("");
  await driver.wait(async () => (await heading()) === "Settings", 5_000, "Settings stays in French");
});
