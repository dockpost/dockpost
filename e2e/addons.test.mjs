import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { By, byText, fixtures, launch, until } from "./app.mjs";

let app;
let driver;

before(async () => {
  app = await launch();
  driver = app.driver;
  await driver.findElement(By.css('nav.rail button[title="Add-ons"]')).click();
  await byText(driver, "Install from file");
});

after(() => app?.close());

/** Picks a package in the store, as "Install from file…" does. */
async function pick(name) {
  const input = await driver.findElement(By.css('.store input[type="file"]'));
  await input.sendKeys(`${fixtures}/${name}.zip`);
}

const notesInRail = () => driver.findElements(By.css('nav.rail button[aria-label="Notes"]'));

test("a signed package shows its key, installs, and shows its icon in the rail", async () => {
  await pick("signed");
  await byText(driver, "Signed by the author");
  await driver.findElement(By.css(".consent[open] button.primary")).click();
  await driver.wait(async () => (await notesInRail()).length === 1, 60_000);
  const [button] = await notesInRail();
  assert.equal((await button.findElements(By.css(".icon"))).length, 1);
});

test("the same package again installs without asking", async () => {
  // The first installation's notice says the same; with it still up, this would not wait for its own.
  // Asked in the page: a notice that goes while WebDriver looks for it is a stale element error.
  await driver.wait(() => driver.executeScript("return !document.querySelector('.notice')"), 10_000);
  await pick("signed");
  // The page's header reads the same all along, so only the notice tells that the installation is done.
  await driver.wait(until.elementLocated(By.xpath('//*[contains(@class, "notice") and contains(., "Notes 1.0.0 installed")]')), 60_000);
  assert.equal((await driver.findElements(By.css(".consent[open]"))).length, 0);
});

test("an update signed by another key warns before it installs", async () => {
  await pick("other-key");
  await byText(driver, "Signed by a different author key");
  await driver.findElement(By.xpath('//dialog[@open and contains(@class,"consent")]//button[normalize-space(.)="Cancel"]')).click();
  await driver.wait(async () => (await driver.findElements(By.css(".consent[open]"))).length === 0, 5_000);
});

test("an unsigned package warns before it installs", async () => {
  await pick("unsigned");
  await byText(driver, "Not signed");
  await driver.findElement(By.xpath('//dialog[@open and contains(@class,"consent")]//button[normalize-space(.)="Cancel"]')).click();
});

test("a tampered package is refused", async () => {
  await pick("tampered");
  await byText(driver, "This is not a Dockpost add-on package");
  assert.equal((await driver.findElements(By.css(".consent[open]"))).length, 0);
});

test("an add-on the registry does not list has a page too, with its key", async () => {
  await driver.findElement(By.xpath('//aside//li[contains(., "Notes")]//button[contains(@class, "open")]')).click();
  await driver.findElement(By.xpath('//nav[contains(@class, "pages")]/button[.="Access"]')).click();
  const page = await driver.findElement(By.css(".store .details"));
  await driver.wait(async () => /What it can do[\s\S]*Signed by the author/.test(await page.getText()), 5_000);
});

test("removing the add-on takes it out of the rail", async () => {
  const remove = By.css(".store .actions .remove");
  await driver.findElement(remove).click();
  await byText(driver, "Remove Notes with its data?");
  await driver.findElement(remove).click();
  await driver.wait(async () => (await notesInRail()).length === 0, 10_000);
});
