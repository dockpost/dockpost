<script lang="ts">
  import { tick, untrack } from "svelte";

  import { errorMessage, installFromRegistry, listAccounts, listAddons, registryIndex } from "./core";
  import { addonDescription, addonName, permissionText, t } from "./i18n.svelte";
  import Logo from "./Logo.svelte";
  import Preferences from "./Preferences.svelte";
  import { notify, shell, show } from "./shell.svelte";
  import { finishSetup, markAddonsChosen, missing, type Offer, offers, STEPS } from "./setup";
  import UpdateChoices from "./UpdateChoices.svelte";

  let dialog: HTMLDialogElement | undefined = $state();
  let accounts = $state(0);
  /** The recommended add-ons not installed yet; null while the registry is asked. */
  let offered: Offer[] | null = $state(null);
  let offlineError: string | null = $state(null);
  /** Whether each offered add-on is checked, by ID. */
  let chosen: Record<string, boolean> = $state({});
  let installing = $state(false);
  /** The add-on being installed, and how far along the chosen ones are. */
  let progress = $state({ name: "", step: 0, of: 0 });
  let lacking = $state({ provider: false, mailView: false });

  // The setup steps aside while a step's sheet or the store is open, and comes back after it.
  $effect(() => {
    if (!dialog) return;
    const showing = shell.setup !== null && shell.sheet === null && !shell.store;
    if (showing && !dialog.open) {
      dialog.showModal();
      listAccounts().then(
        (list) => (accounts = list.length),
        () => {},
      );
    } else if (!showing && dialog.open) dialog.close();
  });

  const step = $derived(STEPS[shell.setup ?? 0]!);
  const last = $derived(shell.setup === STEPS.length - 1);
  /** An account can be added and none is there: that comes first, and Skip is the way past it. */
  const lacksAccount = $derived(step === "accounts" && !accounts && !lacking.provider);

  // Each step reads what it shows when it comes up, also after a sheet it opened.
  $effect(() => {
    if (shell.setup === null || shell.sheet !== null || shell.store) return;
    if (step === "addons") untrack(() => void loadOffers());
    if (step === "accounts") {
      listAddons().then(
        (list) => (lacking = missing(list)),
        () => {},
      );
    }
  });

  // The way on takes the focus, not the first thing in the dialog, which may be Skip.
  $effect(() => {
    void [step, accounts, lacksAccount];
    if (shell.setup === null || shell.sheet !== null || shell.store) return;
    void tick().then(() => dialog?.querySelector<HTMLElement>("footer .primary")?.focus());
  });

  /** What an earlier try found stays until this one is done, so that the buttons do not move. */
  async function loadOffers() {
    try {
      const [index, installed] = await Promise.all([registryIndex(), listAddons()]);
      offered = offers(index, installed);
      offlineError = null;
      // A choice made before Browse add-ons is kept; a new offer starts checked.
      chosen = Object.fromEntries(offered.map((o) => [o.listing.id, chosen[o.listing.id] ?? true]));
    } catch (e) {
      offered = null;
      offlineError = errorMessage(e);
    }
  }

  /** Installs the checked add-ons; the list they were offered in was the consent. */
  async function installChosen() {
    installing = true;
    let changed = false;
    const wanted = offered?.filter((o) => chosen[o.listing.id]) ?? [];
    for (const [i, { listing, release }] of wanted.entries()) {
      progress = { name: addonName(listing.id, listing.name), step: i + 1, of: wanted.length };
      try {
        await installFromRegistry(listing.id, release.version);
        changed = true;
      } catch (e) {
        notify(t("setup.addons.failed", { name: listing.name, error: errorMessage(e) }));
      }
    }
    if (changed) shell.addonsChanged++;
    installing = false;
  }

  async function next() {
    if (step === "addons") await installChosen();
    if (shell.setup !== null) shell.setup++;
  }

  function finish() {
    finishSetup(localStorage);
    markAddonsChosen(localStorage);
    shell.setup = null;
    const mail = shell.views.find((v) => v.slot === "mail.view");
    if (mail) show(mail.id);
  }

  /** Escape skips the setup, as Skip does; it never just hides it. */
  function oncancel(event: Event) {
    event.preventDefault();
    finish();
  }
</script>

<dialog bind:this={dialog} class="setup" {oncancel} aria-labelledby="setup-title">
  <header>
    <Logo size={28} />
    <span class="muted">{t("setup.step", { step: (shell.setup ?? 0) + 1, of: STEPS.length })}</span>
  </header>
  <div class="body">
  <h2 id="setup-title">{t(`setup.${step}.title`)}</h2>
  <p class="lead">{t(`setup.${step}.text`)}</p>

  {#if step === "welcome"}
    <Preferences />
  {:else if step === "updates"}
    <UpdateChoices />
  {:else if step === "accounts"}
    {#if lacking.provider}<p class="note" role="status">{t("setup.accounts.noProvider")}</p>{/if}
    {#if lacking.mailView}<p class="note" role="status">{t("setup.accounts.noMailView")}</p>{/if}
    {#if accounts}
      <p class="muted" role="status">{t("setup.accounts.added", { count: accounts })} {t("setup.accounts.done")}</p>
      <button class="secondary" onclick={() => (shell.sheet = "accounts")}>{t("setup.accounts.more")}</button>
    {/if}
  {:else if step === "addons"}
    {#if offlineError}
      <p class="note" role="alert" title={offlineError}>{t("setup.addons.offline")}</p>
      <button class="secondary" onclick={() => ((offlineError = null), loadOffers())}>{t("setup.addons.retry")}</button>
    {:else if !offered}
      <p class="muted" role="status">{t("registry.loading")}</p>
    {:else if offered.length}
      <ul class="offers">
        {#each offered as { listing, release } (listing.id)}
          {@const can = [...release.permissions.map(permissionText), ...release.network.map((host) => t("addons.network", { host }))]}
          <li>
            <label class="check">
              <input type="checkbox" bind:checked={chosen[listing.id]} disabled={installing} />
              <span>
                <strong>{addonName(listing.id, listing.name)}</strong>
                <span class="muted">{addonDescription(listing.id, listing.description)}</span>
                {#if can.length}<span class="muted can">{can.join(" · ")}</span>{/if}
              </span>
            </label>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted" role="status">{t("setup.addons.none")}</p>
    {/if}
    <button class="secondary" disabled={installing} onclick={() => (shell.store = true)}>{t("setup.addons.browse")}</button>
  {/if}
  </div>

  {#if installing}<p class="muted progress" role="status">{t("setup.addons.progress", progress)}</p>{/if}
  <footer>
    <button class="ghost skip" onclick={finish}>{t("setup.skip")}</button>
    <span>
      {#if shell.setup}<button class="ghost" disabled={installing} onclick={() => shell.setup !== null && shell.setup--}>{t("accounts.back")}</button>{/if}
      {#if lacksAccount}
        <button class="primary" onclick={() => (shell.sheet = "accounts")}>{t("accounts.add")}</button>
      {:else if last}
        <button class="primary" onclick={finish}>{t("setup.finish")}</button>
      {:else}
        <button class="primary next" disabled={installing} onclick={next}>{t(installing ? "setup.addons.installing" : "accounts.continue")}</button>
      {/if}
    </span>
  </footer>
</dialog>

<style>
  dialog {
    width: min(480px, calc(100vw - 32px));
    padding: 24px 26px 20px;
    border: 1px solid var(--line);
    border-radius: 14px;
    background: var(--surface);
    color: var(--ink);
    box-shadow: var(--shadow);
  }
  /* The buttons stay in sight however long a step is. */
  dialog[open] {
    display: flex;
    flex-direction: column;
    max-height: calc(100vh - 32px);
  }
  .body {
    min-height: 0;
    overflow-y: auto;
    /* Room for the focus rings, which the scrolling would cut off. */
    margin: 0 -4px;
    padding: 0 4px 4px;
  }
  .progress {
    margin: 12px 0 0;
  }
  dialog::backdrop {
    background: rgb(0 0 0 / 0.3);
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    color: var(--ink);
  }
  h2 {
    margin: 16px 0 6px;
    font-size: 19px;
  }
  .lead {
    margin: 0 0 18px;
    color: var(--muted);
  }
  .muted {
    color: var(--muted);
    font-size: 12px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .offers {
    list-style: none;
    margin: 0 0 14px;
    padding: 0;
    display: grid;
    gap: 10px;
  }
  .offers .check {
    align-items: flex-start;
  }
  .offers .check > span {
    display: grid;
    gap: 2px;
  }
  .offers input {
    margin-top: 3px;
  }
  .can {
    font-size: 12px;
  }
  .note {
    margin: 0 0 12px;
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--hover);
  }
  footer {
    display: flex;
    justify-content: space-between;
    align-items: center;
    margin-top: 18px;
  }
  footer span {
    display: flex;
    gap: 8px;
  }
  button {
    border: 0;
    border-radius: 8px;
    padding: 8px 14px;
    font: inherit;
    cursor: pointer;
    background: transparent;
    color: var(--ink);
  }
  .ghost:hover {
    background: var(--hover);
  }
  .skip {
    color: var(--muted);
  }
  .primary {
    background: var(--accent);
    color: var(--accent-ink);
  }
  .secondary {
    border: 1px solid var(--line);
    background: var(--paper);
  }
  .secondary:hover {
    background: var(--hover);
  }
</style>
