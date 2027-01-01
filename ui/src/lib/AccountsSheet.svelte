<script lang="ts">
  import {
    type AccountView,
    type Identity,
    type MailboxView,
    type Service,
    accountIdentity,
    accountProviders,
    addAccount,
    addAccountOAuth,
    cancelSignIn,
    discoverAccount,
    discoverServers,
    errorMessage,
    hostOf,
    listAccounts,
    listMailboxes,
    onSyncEvents,
    removeAccount,
    setAccountIdentity,
    setContract,
  } from "./core";
  import { lightDismiss } from "./dismiss";
  import { t } from "./i18n.svelte";
  import { shell } from "./shell.svelte";

  let accounts: AccountView[] = $state([]);
  let mailboxes: Record<string, MailboxView[] | string> = $state({});
  let confirming: string | null = $state(null);
  /** Names and signatures, of the accounts whose fields were opened. */
  let identities: Record<string, Identity> = $state({});

  /** The account whose name and signature were just saved. */
  let saved: string | null = $state(null);

  let address = $state("");
  /** The server found for the address; null until then. */
  let service: Service | null = $state(null);
  /** The form asks for the server too: nothing was found for the address, or the user knows better. */
  let byHand = $state(false);
  let notFound = $state(false);
  /** What was not found is a server the user named, not one for the address. */
  let tried = $state(false);
  /** An installed provider speaks IMAP and SMTP, so there may be a second server, for sending. */
  let mailServers = $state(false);
  let method: "browser" | "password" = $state("browser");
  let server = $state("");
  let smtp = $state("");
  let dav = $state("");
  /** The user's name on their messages, which no server tells. */
  let senderName = $state("");
  let issuer = $state("");
  let clientId = $state("");
  let username = $state("");
  let password = $state("");
  let busy = $state(false);
  /** Counts the attempts to find or sign in to a server; what one given up brings is ignored. */
  let attempt = 0;
  let error: string | null = $state(null);
  /** What an account just added could not get, though the rest of it works. */
  let refused: string | null = $state(null);
  /** The add-account steps are showing instead of the list. */
  let adding = $state(false);
  /** Opened to sign in to one account again: done with that, the sheet closes too. */
  let direct = false;

  let dialog: HTMLDialogElement | undefined = $state();
  /** The add-account steps, a dialog of their own over the overview. */
  let addDialog: HTMLDialogElement | undefined = $state();

  $effect(() => {
    if (!adding || !addDialog || addDialog.open) return;
    addDialog.showModal();
    addDialog.querySelector<HTMLInputElement>("form input")?.focus();
  });

  /** The add dialog closed, by finishing, Escape or its close button: back to the overview. */
  function addClosed() {
    adding = false;
    address = "";
    startOver();
    if (direct && !refused) close();
    direct = false;
  }

  $effect(() =>
    onSyncEvents((event) => {
      if (event.error) mailboxes[event.account] = t("accounts.syncFailed", { error: errorMessage(event.error) });
      else void showMailboxes(event.account);
    }),
  );

  $effect(() => {
    if (shell.sheet === "accounts" && dialog && !dialog.open) {
      dialog.showModal();
      const again = shell.signIn;
      shell.signIn = null;
      void load().then(() => {
        const account = accounts.find((a) => a.id === again);
        direct = !!account;
        if (account) void signInAgain(account);
        else adding = accounts.length === 0;
      });
    }
  });

  async function load() {
    try {
      accounts = await listAccounts();
      for (const account of accounts) void showMailboxes(account.id);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function showMailboxes(id: string) {
    try {
      mailboxes[id] = await listMailboxes(id);
    } catch (e) {
      mailboxes[id] = errorMessage(e);
    }
  }

  async function submit(event?: SubmitEvent) {
    event?.preventDefault();
    const mine = ++attempt;
    busy = true;
    error = null;
    try {
      if (service) await signIn(service, mine);
      else await find(mine);
    } catch (e) {
      if (mine !== attempt) return;
      // A right password is refused too where the provider wants another one, or IMAP is off.
      const rejected = service?.smtp && (e as { code?: string } | null)?.code === "unauthorized";
      error = rejected ? t("accounts.mailRejected") : errorMessage(e);
    } finally {
      if (mine === attempt) {
        password = "";
        busy = false;
      }
    }
  }

  /** Stops waiting for a server or the browser, so the form can be used again. */
  function giveUp() {
    if (!busy) return;
    attempt++;
    busy = false;
    void cancelSignIn();
  }

  /** Looks for the address's server; a web address typed by hand is tried even if it hides. */
  async function find(mine: number) {
    const typed = byHand && (server.trim() || dav.trim());
    const providers = await accountProviders();
    const [found] = typed ? await discoverServers(server, smtp, dav) : await discoverAccount(address);
    if (mine !== attempt) return;
    mailServers = providers.some((p) => p.mailServers);
    const maybe = typed && (!mailServers || typed.startsWith("https://"));
    const provider = maybe ? providers.find((p) => !p.mailServers) : undefined;
    const chosen = found ?? (provider ? { ...provider, provider: provider.id, server, smtp: null, caldav: null, carddav: null, username: null } : null);
    notFound = !chosen;
    tried = !!typed;
    byHand ||= notFound;
    if (!chosen) return;
    service = chosen;
    method = chosen.signIn[0] ?? "password";
    username = chosen.username ?? (address.includes("@") ? address.trim() : "");
    // Most people have one name, so the one they gave for another account is offered.
    for (const { id } of accounts) senderName ||= (await accountIdentity(id).catch(() => null))?.name ?? "";
  }

  /** The host for calendars and contacts beside the mail servers, if the service has one. */
  const davHost = (service: Service) => {
    const url = service.caldav ?? service.carddav;
    return url ? hostOf(url) : null;
  };
  const servesMail = (service: Service) => !!service.smtp || !davHost(service);

  /** Signs in to the account's server once more, for what its add-on can do by now. */
  async function signInAgain(account: AccountView) {
    adding = true;
    error = refused = null;
    address = account.name;
    await submit();
    // With nothing to type, the browser opens at once.
    if (adding && service && !service.askIdentityProvider && method === "browser") await submit();
  }

  /** Mail servers go back into the form to be corrected; for others, the address decides. */
  function change() {
    const { server: imap, smtp: sending, caldav, carddav } = service!;
    startOver();
    const other = caldav ?? carddav ?? "";
    if (sending) [server, smtp, dav, byHand] = [imap, sending, other, true];
    else if (other) [dav, byHand] = [other, true];
  }

  async function signIn(service: Service, mine: number) {
    const account =
      method === "browser"
        ? await addAccountOAuth(service, issuer, clientId, address)
        : await addAccount(service, address, username, password);
    accounts = [...accounts.filter((a) => a.id !== account.id), account];
    const offers = (contract: string) => account.contracts.some((c) => c.name === contract);
    const lacks = (service.caldav && !offers("calendar.store")) || (service.carddav && !offers("contacts.store"));
    refused = lacks ? t("accounts.davRefused", { name: account.name, host: davHost(service)! }) : null;
    if (senderName.trim() && offers("mail.store")) {
      const identity = await accountIdentity(account.id);
      if (!identity.name) await setAccountIdentity(account.id, { ...identity, name: senderName });
    }
    if (mine === attempt) addDialog?.close();
    void showMailboxes(account.id);
  }

  async function toggle(account: AccountView, contract: string, box: HTMLInputElement) {
    const enabled = box.checked;
    try {
      await setContract(account.id, contract, enabled);
      account.contracts = account.contracts.map((c) => (c.name === contract ? { ...c, enabled } : c));
    } catch (e) {
      box.checked = !enabled;
      error = errorMessage(e);
    }
  }

  function back() {
    if (service) startOver();
    else addDialog?.close();
  }

  function startOver() {
    giveUp();
    service = null;
    byHand = notFound = false;
    error = null;
    server = smtp = dav = senderName = username = password = issuer = clientId = "";
  }

  async function showIdentity(id: string) {
    try {
      identities[id] ??= await accountIdentity(id);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function saveIdentity(id: string) {
    try {
      saved = null;
      await setAccountIdentity(id, identities[id]!);
      saved = id;
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function remove(id: string) {
    try {
      await removeAccount(id);
      accounts = accounts.filter((a) => a.id !== id);
    } catch (e) {
      error = errorMessage(e);
    }
    confirming = null;
  }

  function summary(state: MailboxView[] | string | undefined): string {
    if (state === undefined || state.length === 0) return t("accounts.syncing");
    if (typeof state === "string") return state;
    const inbox = state.find((m) => m.role === "inbox");
    const folders = t("accounts.folders", { count: state.length });
    return inbox ? t("accounts.inbox", { folders, count: inbox.unread }) : folders;
  }

  /** How Dockpost talks to a server. The core insists on encryption, except on this computer. */
  function connection(server: string): string {
    const url = new URL(server);
    const local = /^(localhost|127\..*|\[::1\])$/.test(url.hostname);
    const open = local && (url.protocol === "http:" || url.protocol === "imap:");
    const secure = t(open ? "accounts.notEncrypted" : "accounts.encrypted");
    return url.protocol.startsWith("imap") ? `IMAP, ${secure}` : secure;
  }

  /** A contract's name for people; contracts the shell does not know keep their ID. */
  function offerName(contract: string): string {
    const key = `contract.${contract}`;
    const name = t(key);
    return name === key ? contract : name;
  }

  function close() {
    dialog?.close();
  }
</script>

<dialog use:lightDismiss bind:this={dialog} onclose={() => (shell.sheet = null)} aria-labelledby="accounts-title">
  <header>
    <h2 id="accounts-title">{t("accounts.title")}</h2>
    <button class="ghost" onclick={close} aria-label={t("close")}>✕</button>
  </header>

  {#if accounts.length}
    <ul class="accounts">
      {#each accounts as account (account.id)}
        <li>
          <div class="who">
            <strong>{account.name}</strong>
            <span>{hostOf(account.server)} · {connection(account.server)} · {summary(mailboxes[account.id])}</span>
            <span class="contracts">
              {#each account.contracts as contract (contract.name)}
                <label class="contract">
                  <input
                    type="checkbox"
                    checked={contract.enabled}
                    onchange={(event) => toggle(account, contract.name, event.currentTarget)}
                  />
                  {offerName(contract.name)}
                </label>
              {/each}
            </span>
            {#if account.signInFor.length || account.soonerAfterSignIn}
              <div class="again">
                {#if account.signInFor.length}
                  <p>{t("accounts.signInNeeded", { what: account.signInFor.map(offerName).join(", "), account: account.name })}</p>
                {/if}
                {#if account.soonerAfterSignIn}<p>{t("accounts.signInSooner")}</p>{/if}
                <button class="primary" onclick={() => signInAgain(account)}>{t("accounts.signInAgain")}</button>
              </div>
            {/if}
            {#if account.contracts.some((c) => c.name === "mail.store" && c.enabled)}
              {@const identity = identities[account.id]}
              <details class="identity" ontoggle={(event) => event.currentTarget.open && showIdentity(account.id)}>
                <summary>{t("accounts.identity")}</summary>
                {#if identity}
                  <label>
                    {t("accounts.senderName")}
                    <input bind:value={identity.name} oninput={() => saveIdentity(account.id)} placeholder="Jane Doe" autocomplete="name" />
                  </label>
                  <label>
                    {t("accounts.signature")}
                    <textarea bind:value={identity.signature} oninput={() => saveIdentity(account.id)} rows="4"></textarea>
                  </label>
                  <p class="muted small" role="status">{saved === account.id ? `✓ ${t("accounts.identitySaved")}` : t("accounts.identitySaves")}</p>
                  <p class="muted small">{t("accounts.identityHelp")}</p>
                {/if}
              </details>
            {/if}
          </div>
          {#if confirming === account.id}
            <span class="confirm">
              {t("accounts.confirmRemove")}
              <button class="danger" onclick={() => remove(account.id)}>{t("accounts.remove")}</button>
              <button class="ghost" onclick={() => (confirming = null)}>{t("cancel")}</button>
            </span>
          {:else}
            <button class="ghost" onclick={() => (confirming = account.id)}>{t("accounts.remove")}</button>
          {/if}
        </li>
      {/each}
    </ul>
  {:else}
    <p class="muted">{t("accounts.none")}</p>
  {/if}
  {#if refused}<p class="note" role="status">{refused}</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <button class="primary add" onclick={() => ((adding = true), (error = refused = null))}>{t("accounts.add")}</button>
</dialog>

<dialog use:lightDismiss bind:this={addDialog} onclose={addClosed} aria-labelledby="add-account-title">
  <header>
    <h2 id="add-account-title">{t("accounts.add")}</h2>
    <button class="ghost" onclick={() => addDialog?.close()} aria-label={t("close")}>✕</button>
  </header>
  <form onsubmit={submit}>
    <p class="muted small">{t("accounts.step", { step: service ? 2 : 1, of: 2 })}</p>
    <p class="lead">{t(service ? "accounts.stepSignIn" : "accounts.stepAddress")}</p>
    {#if !service}
      <label>
        {t("accounts.address")}
        <input bind:value={address} placeholder="jane@example.com" required autocomplete="email" />
      </label>
      {#if notFound}<p class="muted small" role="status">{t(!mailServers ? "accounts.needsImap" : tried ? "accounts.noAnswer" : "accounts.notFound")}</p>{/if}
      {#if byHand}
        <label>
          {t(mailServers ? "accounts.imap" : "accounts.server")}
          <input name="server" bind:value={server} placeholder="mail.example.com" autocomplete="url" />
        </label>
        {#if mailServers}
          <label>
            {t("accounts.smtp")}
            <input name="smtp" bind:value={smtp} placeholder="smtp.example.com" autocomplete="off" />
          </label>
          <label>
            {t("accounts.dav")}
            <input name="dav" bind:value={dav} placeholder="dav.example.com" autocomplete="off" />
          </label>
        {/if}
      {/if}
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="buttons">
        <button type="button" class="ghost" onclick={back}>{t("cancel")}</button>
        <button class="primary" disabled={busy}>
          {busy ? t("accounts.searching") : t("accounts.continue")}
        </button>
      </div>
    {:else}
      <p class="found">
        {#if service.smtp}
          <span>
            {t("accounts.receiving", { host: hostOf(service.server) })}<br />
            {t("accounts.sending", { host: hostOf(service.smtp) })}
            {#if davHost(service)}<br />{t("accounts.davFound", { host: davHost(service)! })}{/if}
          </span>
        {:else if davHost(service)}
          {t("accounts.davFound", { host: davHost(service)! })}
        {:else}
          {t("accounts.found", { host: hostOf(service.server) })}
        {/if}
        <button type="button" class="ghost" onclick={change}>{t("accounts.change")}</button>
      </p>
      {#if service.signIn.length > 1}
        <div class="methods" role="radiogroup" aria-label={t("accounts.method")}>
          {#each service.signIn as flow (flow)}
            <label class="method">
              <input type="radio" bind:group={method} value={flow} onchange={giveUp} />
              {t(flow === "browser" ? "accounts.browser" : "accounts.appPassword")}
            </label>
          {/each}
        </div>
      {/if}
      {#if method === "browser"}
        {#if service.askIdentityProvider}
          <details>
            <summary>{t("accounts.idp")}</summary>
            <p class="muted small">{t("accounts.idpHelp")}</p>
            <label>
              {t("accounts.issuer")}
              <input bind:value={issuer} placeholder="https://id.example.com" autocomplete="off" />
            </label>
            <label>
              {t("accounts.clientId")}
              <input bind:value={clientId} placeholder="dockpost" autocomplete="off" />
            </label>
          </details>
        {/if}
      {:else}
        <label>
          {t("accounts.username")}
          <input bind:value={username} placeholder="jane@example.com" required autocomplete="username" />
        </label>
        <label>
          {t(service.smtp ? "accounts.password" : "accounts.appPassword")}
          <input bind:value={password} type="password" required autocomplete="current-password" />
        </label>
        <details>
          <summary>{t("accounts.appPasswordWhat")}</summary>
          <p class="muted small">{t("accounts.appPasswordHelp")}</p>
        </details>
      {/if}
      {#if servesMail(service)}
        <label>
          {t("accounts.senderName")}
          <input name="sender" bind:value={senderName} placeholder="Jane Doe" autocomplete="name" />
        </label>
      {/if}
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="buttons">
        <button type="button" class="ghost" onclick={back}>{t("accounts.back")}</button>
        <button class="primary" disabled={busy}>
          {#if busy}{t(method === "browser" ? "accounts.waiting" : "accounts.signingIn")}{:else}{t("accounts.submit")}{/if}
        </button>
      </div>
      <p class="muted small">
        {#if service.smtp && !error}{t("accounts.mailHelp")}{/if}
        {t(method === "browser" ? "accounts.browserHelp" : "accounts.passwordHelp")}
      </p>
    {/if}
  </form>
</dialog>

<style>
  dialog {
    width: min(520px, calc(100vw - 32px));
    padding: 20px 22px;
    border: 1px solid var(--line);
    border-radius: 14px;
    background: var(--surface);
    color: var(--ink);
    box-shadow: var(--shadow);
  }
  dialog[open] {
    animation: rise var(--fast) var(--ease);
  }
  dialog::backdrop {
    background: rgb(0 0 0 / 0.18);
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  h2 {
    margin: 0;
    font-size: 17px;
  }
  .accounts {
    list-style: none;
    margin: 14px 0 0;
    padding: 0;
  }
  .accounts li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 0;
    border-bottom: 1px solid var(--line);
  }
  .who {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .who span,
  .muted {
    color: var(--muted);
  }
  .contracts {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    margin-top: 2px;
  }
  .contract {
    flex-direction: row;
    align-items: center;
    gap: 4px;
  }
  .again {
    margin-top: 8px;
    padding: 10px 12px;
    border-radius: 8px;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
  }
  .again p {
    margin: 0 0 8px;
  }
  .note {
    margin: 12px 0 0;
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--hover);
    font-size: 13px;
  }
  .confirm {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-top: 18px;
  }
  .add {
    margin-top: 16px;
  }
  .lead {
    margin: 0;
    font-size: 13px;
  }
  .buttons {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .buttons .primary {
    margin-left: auto;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--muted);
  }
  .identity {
    margin-top: 6px;
  }
  .identity .small {
    margin-top: 8px;
  }
  textarea {
    resize: vertical;
    font: inherit;
  }
  input,
  textarea {
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--paper);
  }
  button {
    border: 0;
    border-radius: 8px;
    padding: 8px 14px;
    cursor: pointer;
    background: transparent;
  }
  .ghost:hover {
    background: var(--hover);
  }
  .primary {
    align-self: flex-start;
    background: var(--accent);
    color: var(--accent-ink);
  }
  .primary:disabled {
    opacity: 0.6;
    cursor: progress;
  }
  .danger {
    background: #c2362f;
    color: #fff;
  }
  .error {
    margin: 0;
    color: #c2362f;
  }
  .small {
    margin: 0;
    font-size: 12px;
  }
  .found {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: 0;
    font-size: 13px;
  }
  .methods {
    display: flex;
    gap: 16px;
  }
  .method {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    color: var(--ink);
  }
  details {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  details[open] {
    padding-bottom: 4px;
  }
  details > label {
    margin-top: 8px;
  }
  summary {
    cursor: pointer;
    color: var(--muted);
    font-size: 13px;
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(-6px) scale(0.98);
    }
  }
</style>
