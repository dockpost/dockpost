// The first-run setup: its steps, the add-ons step without a registry, stepping aside for
// the accounts sheet, and not coming back once finished.
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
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
  // For looking at: a picture of the step, if SHOTS names a folder for it.
  if (process.env.SHOTS) writeFileSync(join(process.env.SHOTS, "setup.png"), await driver.takeScreenshot(), "base64");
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

  await driver.findElement(By.xpath('//dialog[contains(@class,"setup")]//button[normalize-space(.)="Skip setup"]')).click();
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

test("Ctrl + and Ctrl 0 change the size of everything, and the settings show it", async () => {
  const width = () => driver.executeScript("return innerWidth");
  const normal = await width();
  const press = (key) => driver.actions().keyDown("\uE009").sendKeys(key).keyUp("\uE009").perform();
  await press("+");
  await driver.wait(async () => (await width()) < normal, 5_000, "nothing grew");
  // WebDriver aims beside things in a page drawn larger, so the page clicks itself.
  const click = (css) => driver.executeScript("document.querySelector(arguments[0]).click()", css);
  await click('header.top-bar button[aria-label="Settings"]');
  const settings = await open('dialog[aria-labelledby="settings-title"]');
  await settings.findElement(By.xpath('.//option[normalize-space(.)="110 %"][@value="1.1"]'));
  assert.equal(await driver.executeScript("return document.querySelectorAll('dialog[aria-labelledby=\"settings-title\"] select')[2].value"), "1.1");
  await click('dialog[open] button[aria-label="Close"]');
  await press("0");
  await driver.wait(async () => (await width()) === normal, 5_000, "the size did not come back");
});

test("? lists the shortcuts, and the settings read the update choices anew", async () => {
  await driver.actions().sendKeys("?").perform();
  const sheet = await open('dialog[aria-labelledby="shortcuts-title"]');
  assert.match(await sheet.getText(), /Larger text\s*Ctrl \+/);
  await sheet.findElement(By.css("button")).click();
  await driver.executeScript('localStorage.setItem("dockpost.addonUpdates", "off")');
  await driver.findElement(By.css('header.top-bar button[aria-label="Settings"]')).click();
  const settings = await open('dialog[aria-labelledby="settings-title"]');
  const box = await settings.findElement(By.xpath('.//label[contains(., "Update add-ons automatically")]/input'));
  assert.equal(await box.isSelected(), false);
  await settings.findElement(By.css('button[aria-label="Close"]')).click();
});
