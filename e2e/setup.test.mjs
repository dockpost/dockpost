// The first-run setup: its steps, stepping aside for the accounts sheet, and not coming back once finished.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { By, launch, until } from "./app.mjs";

let app;
let driver;

before(async () => {
  app = await launch({ setup: true });
  driver = app.driver;
});

after(async () => {
  await app?.close();
});

const title = async () => (await driver.findElement(By.css("dialog.setup[open] h2"))).getText();
const next = async () => (await driver.findElement(By.css("dialog.setup[open] button.next"))).click();
const open = (selector) => driver.wait(until.elementLocated(By.css(`${selector}[open]`)), 10_000);

test("a first start walks through the setup, and the accounts step returns to it", async () => {
  await open("dialog.setup");
  assert.equal(await title(), "Welcome to Dockpost");
  await driver.findElement(By.css("dialog.setup select"));
  await next();
  assert.equal(await title(), "Updates");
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

  await next();
  assert.equal(await title(), "Add-ons");
  await driver.findElement(By.xpath('//dialog[contains(@class,"setup")]//button[normalize-space(.)="Start using Dockpost"]')).click();
  await driver.wait(async () => !(await driver.findElements(By.css("dialog.setup[open]"))).length, 5_000);
  assert.equal(await driver.executeScript('return localStorage.getItem("dockpost.setup")'), "done");
});
