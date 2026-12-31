<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";

  import { errorMessage, HELP, openLink, updateCheck } from "./core";
  import { desktopEnabled, setDesktopEnabled } from "./desktop";
  import { lightDismiss } from "./dismiss";
  import { t } from "./i18n.svelte";
  import Preferences from "./Preferences.svelte";
  import { shell } from "./shell.svelte";
  import UpdateChoices from "./UpdateChoices.svelte";

  let dialog: HTMLDialogElement | undefined = $state();
  let version: string | null = $state(null);
  let checking = $state(false);
  let checked: string | null = $state(null);

  $effect(() => {
    if (shell.sheet === "settings" && dialog && !dialog.open) {
      dialog.showModal();
      checked = null;
      invoke<{ version: string }>("core_info").then(
        (info) => (version = info.version),
        () => {},
      );
    }
  });

  /** A found update shows in the update notice, which this dialog would cover and block; here only the other outcomes are said. */
  async function checkNow() {
    checking = true;
    checked = null;
    try {
      shell.update = await updateCheck();
      if (shell.update) dialog?.close();
      else checked = t("settings.upToDate");
    } catch (e) {
      checked = errorMessage(e);
    } finally {
      checking = false;
    }
  }
</script>

<dialog use:lightDismiss bind:this={dialog} onclose={() => (shell.sheet = null)} aria-labelledby="settings-title">
  <header>
    <h2 id="settings-title">{t("settings.title")}</h2>
    <button class="ghost" onclick={() => dialog?.close()} aria-label={t("close")}>✕</button>
  </header>
  <!-- Read anew each time: the setup and other windows change these choices too. -->
  {#key shell.sheet}
  <Preferences />

  <div class="desktop">
    {#each ["notifications", "reminders", "background"] as const as choice (choice)}
      <label class="check">
        <input
          type="checkbox"
          checked={desktopEnabled(localStorage, choice)}
          onchange={(e) => {
            setDesktopEnabled(localStorage, choice, e.currentTarget.checked);
            shell.desktopChanged++;
          }}
        />
        {t(`settings.${choice}`)}
      </label>
    {/each}
    <p class="muted">{t("settings.backgroundHelp")}</p>
  </div>

  <div class="updates">
    <div><UpdateChoices /></div>
    <button class="ghost" disabled={checking} onclick={checkNow}>{t(checking ? "settings.checking" : "settings.checkNow")}</button>
  </div>
  {/key}
  {#if checked}<p class="muted" role="status">{checked}</p>{/if}

  <h3>{t("settings.about")}</h3>
  <p class="about">
    Dockpost {#if version}<span class="muted">{t("settings.version", { version })}</span>{/if}
  </p>
  <p class="muted">{t("settings.aboutText")}</p>
  <p class="links">
    <button class="ghost" onclick={() => (dialog?.close(), (shell.sheet = "shortcuts"))}>{t("command.shortcuts")}</button>
    <button class="ghost" onclick={() => openLink(HELP).catch((e) => (checked = errorMessage(e)))}>{t("command.help")}</button>
  </p>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px));
    padding: 20px 22px;
    border: 1px solid var(--line);
    border-radius: 14px;
    background: var(--surface);
    color: var(--ink);
    box-shadow: var(--shadow);
  }
  dialog::backdrop {
    background: rgb(0 0 0 / 0.18);
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    margin-bottom: 16px;
  }
  h2 {
    margin: 0;
    font-size: 17px;
  }
  h3 {
    margin: 22px 0 6px;
    font-size: 14px;
  }
  label.check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
  }
  .desktop {
    display: grid;
    gap: 8px;
    margin-top: 16px;
  }
  .desktop .muted {
    margin: 0 0 0 24px;
  }
  .updates {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    margin-top: 16px;
    font-size: 13px;
  }
  .links {
    margin: 8px 0 0 -10px;
  }
  .about {
    margin: 0;
  }
  .muted {
    margin: 6px 0 0;
    color: var(--muted);
    font-size: 12px;
  }
  .about .muted {
    margin-left: 4px;
  }
  .ghost {
    flex: none;
    border: 0;
    padding: 6px 10px;
    border-radius: 8px;
    background: transparent;
    color: var(--accent);
    font: inherit;
    cursor: pointer;
  }
  .ghost:hover {
    background: var(--hover);
  }
  .ghost:disabled {
    opacity: 0.6;
    cursor: progress;
  }
  header .ghost {
    color: var(--ink);
  }
</style>
