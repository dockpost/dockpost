// Adding an account at IMAP and SMTP servers, which the test plays itself.
import assert from "node:assert/strict";
import { createServer } from "node:net";
import { createInterface } from "node:readline";
import { after, before, test } from "node:test";

import { By, byText, launch, until } from "./app.mjs";

const PASSWORD = "correct horse";
const token = (password) => Buffer.from(`\0jane@nowhere.invalid\0${password}`).toString("base64");

let app;
let driver;
let imap;
let smtp;

/** A server on loopback that says `greeting` and then what `answer` returns for each line. */
async function play(greeting, answer) {
  const server = createServer((socket) => {
    socket.on("error", () => {});
    socket.write(greeting);
    createInterface({ input: socket }).on("line", (line) => socket.write(answer(line)));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return server;
}

before(async () => {
  imap = await play("* OK hello\r\n", (line) => {
    if (line === "d2 CAPABILITY") return "* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\nd2 OK\r\n";
    if (line === "d3 AUTHENTICATE PLAIN") return "+ \r\n";
    const [, tag, command] = /^(a\d+) (\w+)/.exec(line) ?? [];
    // Signed in: an empty mailbox.
    if (tag) return `${{ CAPABILITY: "* CAPABILITY IMAP4rev1\r\n", LIST: '* LIST () "/" INBOX\r\n' }[command] ?? ""}${tag} OK\r\n`;
    return line === token(PASSWORD) ? "d3 OK in\r\n" : "d3 NO [AUTHENTICATIONFAILED] no\r\n";
  });
  smtp = await play("220 hello\r\n", (line) => {
    if (line.startsWith("EHLO")) return "250 AUTH PLAIN\r\n";
    return line === `AUTH PLAIN ${token(PASSWORD)}` ? "235 in\r\n" : "535 no\r\n";
  });
  app = await launch();
  driver = app.driver;
});

after(async () => {
  await app?.close();
  imap?.close();
  smtp?.close();
});

const url = (scheme, server) => `${scheme}://127.0.0.1:${server.address().port}`;
const input = (selector) => driver.wait(until.elementLocated(By.css(`dialog[open] form input${selector}`)), 30_000);
const next = () => driver.findElement(By.css("dialog[open] form button.primary")).click();

test("an account at servers named by hand is added, after a wrong server and a wrong password", async () => {
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  await (await input('[autocomplete="email"]')).sendKeys("jane@nowhere.invalid");
  await next();
  await byText(driver, "No mail server answered for this address.", 30_000);
  // Nothing listens on port 1.
  await (await input('[name="server"]')).sendKeys("imap://127.0.0.1:1");
  await next();
  await byText(driver, "No mail server answered there.", 30_000);
  await (await input('[name="server"]')).clear();
  await (await input('[name="server"]')).sendKeys(url("imap", imap));
  await (await input('[name="smtp"]')).sendKeys(url("smtp", smtp));
  await next();
  await byText(driver, `Receiving: 127.0.0.1:${imap.address().port}`);
  await byText(driver, `Sending: 127.0.0.1:${smtp.address().port}`);

  // Both servers can be corrected before any password is asked for.
  await driver.findElement(By.xpath('//dialog[@open]//button[normalize-space(.)="Change"]')).click();
  assert.equal(await (await input('[name="server"]')).getAttribute("value"), url("imap", imap));
  await next();

  assert.equal(await (await input('[autocomplete="username"]')).getAttribute("value"), "jane@nowhere.invalid");
  await (await input('[type="password"]')).sendKeys("wrong");
  await next();
  const refused = await driver.wait(until.elementLocated(By.css('dialog[open] form [role="alert"]')), 30_000);
  assert.match(await refused.getText(), /app password/);
  await (await input('[name="sender"]')).sendKeys("Jane Doe");
  await (await input('[type="password"]')).sendKeys(PASSWORD);
  await next();
  const account = await driver.wait(until.elementLocated(By.css("dialog[open] ul.accounts li")), 30_000);
  assert.match(await account.getText(), /jane@nowhere\.invalid/);
  await account.findElement(By.css("details.identity summary")).click();
  const name = await driver.wait(until.elementLocated(By.css('details.identity input[autocomplete="name"]')), 5_000);
  assert.equal(await name.getAttribute("value"), "Jane Doe", "the name asked for while signing in");
});

test("a view says when an account needs a new sign-in to fill it, starts that, and can hide it", async () => {
  // As if the account came from before its provider served contacts.
  await driver.executeScript(`
    const real = window.fetch;
    window.fetch = async (url, ...rest) => {
      const answer = await real(url, ...rest);
      if (!String(url?.url ?? url).endsWith("list_accounts")) return answer;
      const accounts = (await answer.json()).map((a) => ({ ...a, signInFor: ["contacts.store"], soonerAfterSignIn: true }));
      return new Response(JSON.stringify(accounts), { status: answer.status, headers: answer.headers });
    };
  `);
  const sheets = () => driver.findElements(By.css("dialog[open]"));
  // The test before leaves the accounts open.
  await driver.findElement(By.css('dialog[open] button[aria-label="Close"]')).click();
  await driver.wait(async () => !(await sheets()).length, 5_000);
  await driver.findElement(By.css('nav.rail button[aria-label="Accounts"]')).click();
  await driver.wait(until.elementLocated(By.css("dialog[open] .again button.primary")), 10_000);
  await byText(driver, "New mail shows within seconds");
  await driver.findElement(By.css('dialog[open] button[aria-label="Close"]')).click();
  await driver.wait(async () => !(await sheets()).length, 5_000);

  assert.equal((await driver.findElements(By.css(".view:not([hidden]) .signin"))).length, 0, "the mail view does not need it");
  await driver.findElement(By.css('nav.rail button[aria-label="Contacts"]')).click();
  const notice = await driver.wait(until.elementLocated(By.css(".view:not([hidden]) .signin")), 10_000);
  assert.match(await notice.getText(), /Contacts from jane@nowhere\.invalid\. Sign in once more/);
  await notice.findElement(By.css("button.primary")).click();
  await driver.wait(until.elementLocated(By.css('dialog[open][aria-labelledby="add-account-title"]')), 10_000);
  assert.equal(await (await input('[autocomplete="email"]')).getAttribute("value"), "jane@nowhere.invalid");
  await driver.findElement(By.css('dialog[aria-labelledby="add-account-title"] button[aria-label="Close"]')).click();
  await driver.wait(async () => !(await sheets()).length, 5_000, "back to the view, past the accounts");
  await notice.findElement(By.css('button[aria-label="Close"]')).click();
  await driver.wait(async () => !(await driver.findElements(By.css(".signin"))).length, 5_000);
});
