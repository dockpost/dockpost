<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";

  import { errorMessage, updateCheck } from "./core";
  import { CATALOGS, chooseLanguage, language, languageName, systemLanguage, t } from "./i18n.svelte";
  import { shell } from "./shell.svelte";
  import { applyTheme, loadTheme, saveTheme, type Theme } from "./theme";
  import { setUpdatesEnabled, updatesEnabled } from "./updates";

  const THEMES = ["system", "light", "dark"] as const satisfies readonly Theme[];

  let dialog: HTMLDialogElement | undefined = $state();
  let theme: Theme = $state(loadTheme(localStorage));
  let version: string | null = $state(null);
  let checking = $state(false);
  let checked: string | null = $state(null);

  $effect(() => {
    if (shell.sheet === "settings" && dialog && !dialog.open) {
      dialog.showModal();
      theme = loadTheme(localStorage);
      checked = null;
      invoke<{ version: string }>("core_info").then(
        (info) => (version = info.version),
        () => {},
      );
    }
  });

  function chooseTheme(next: Theme) {
    theme = next;
    saveTheme(localStorage, next);
    applyTheme(next);
  }

  /** A found update shows in the update notice; here only the outcome is said. */
  async function checkNow() {
    checking = true;
    checked = null;
    try {
      shell.update = await updateCheck();
      checked = shell.update ? t("update.available", { version: shell.update.version }) : t("settings.upToDate");
    } catch (e) {
      checked = errorMessage(e);
    } finally {
      checking = false;
    }
  }
</script>

<dialog bind:this={dialog} onclose={() => (shell.sheet = null)} aria-labelledby="settings-title">
  <header>
    <h2 id="settings-title">{t("settings.title")}</h2>
    <button class="ghost" onclick={() => dialog?.close()} aria-label={t("close")}>✕</button>
  </header>
  <label>
    {t("settings.language")}
    <select value={language.chosen ?? ""} onchange={(e) => chooseLanguage(e.currentTarget.value || null)}>
      <option value="">{t("settings.system", { language: languageName(systemLanguage()) })}</option>
      {#each Object.keys(CATALOGS) as tag (tag)}
        <option value={tag} lang={tag}>{languageName(tag)}</option>
      {/each}
    </select>
  </label>
  <p class="muted">{t("settings.languageHelp")}</p>

  <label>
    {t("settings.theme")}
    <select value={theme} onchange={(e) => chooseTheme(e.currentTarget.value as Theme)}>
      {#each THEMES as option (option)}
        <option value={option}>{t(`theme.${option}`)}</option>
      {/each}
    </select>
  </label>

  <div class="updates">
    <label class="check">
      <input type="checkbox" checked={updatesEnabled(localStorage)} onchange={(e) => setUpdatesEnabled(localStorage, e.currentTarget.checked)} />
      {t("settings.updates")}
    </label>
    <button class="ghost" disabled={checking} onclick={checkNow}>{t(checking ? "settings.checking" : "settings.checkNow")}</button>
  </div>
  {#if checked}<p class="muted" role="status">{checked}</p>{/if}

  <h3>{t("settings.about")}</h3>
  <p class="about">
    Dockpost {#if version}<span class="muted">{t("settings.version", { version })}</span>{/if}
  </p>
  <p class="muted">{t("settings.aboutText")}</p>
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
  label {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 14px;
    font-size: 13px;
    color: var(--muted);
  }
  label:first-of-type {
    margin-top: 0;
  }
  label.check {
    flex-direction: row;
    align-items: center;
    margin: 0;
    color: var(--ink);
  }
  .updates {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-top: 16px;
  }
  select {
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--paper);
    color: var(--ink);
    font: inherit;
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
