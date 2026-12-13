<script lang="ts">
  import { listAccounts } from "./core";
  import { t } from "./i18n.svelte";
  import Logo from "./Logo.svelte";
  import Preferences from "./Preferences.svelte";
  import { shell } from "./shell.svelte";
  import { finishSetup, STEPS } from "./setup";
  import { setUpdatesEnabled, updatesEnabled } from "./updates";

  let dialog: HTMLDialogElement | undefined = $state();
  let accounts = $state(0);

  // The setup steps aside while a step's sheet is open, and comes back after it.
  $effect(() => {
    if (!dialog) return;
    const showing = shell.setup !== null && shell.sheet === null;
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

  function finish() {
    finishSetup(localStorage);
    shell.setup = null;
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
  <h2 id="setup-title">{t(`setup.${step}.title`)}</h2>
  <p class="lead">{t(`setup.${step}.text`)}</p>

  {#if step === "welcome"}
    <Preferences />
  {:else if step === "updates"}
    <label class="check">
      <input type="checkbox" checked={updatesEnabled(localStorage)} onchange={(e) => setUpdatesEnabled(localStorage, e.currentTarget.checked)} />
      {t("settings.updates")}
    </label>
  {:else if step === "accounts"}
    {#if accounts}<p class="muted" role="status">{t("setup.accounts.added", { count: accounts })}</p>{/if}
    <button class="secondary" onclick={() => (shell.sheet = "accounts")}>{t(accounts ? "setup.accounts.more" : "accounts.add")}</button>
  {:else if step === "addons"}
    <button class="secondary" onclick={() => (shell.sheet = "addons")}>{t("setup.addons.browse")}</button>
  {/if}

  <footer>
    <button class="ghost skip" onclick={finish}>{t("setup.skip")}</button>
    <span>
      {#if shell.setup}<button class="ghost" onclick={() => shell.setup !== null && shell.setup--}>{t("accounts.back")}</button>{/if}
      {#if last}
        <button class="primary" onclick={finish}>{t("setup.finish")}</button>
      {:else}
        <button class="primary next" onclick={() => shell.setup !== null && shell.setup++}>{t("accounts.continue")}</button>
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
  footer {
    display: flex;
    justify-content: space-between;
    align-items: center;
    margin-top: 26px;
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
