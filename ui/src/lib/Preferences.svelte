<script lang="ts">
  import { CATALOGS } from "./catalogs";
  import { chooseLanguage, language, languageName, systemLanguage, t } from "./i18n.svelte";
  import { LEVELS, setZoom, zoom } from "./zoom.svelte";
  import { applyTheme, loadTheme, saveTheme, type Theme } from "./theme";

  /** Language, theme and size, as the settings and the first-run setup ask for them. */
  const THEMES = ["system", "light", "dark"] as const satisfies readonly Theme[];

  let theme: Theme = $state(loadTheme(localStorage));

  function chooseTheme(next: Theme) {
    theme = next;
    saveTheme(localStorage, next);
    applyTheme(next);
  }
</script>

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

<label>
  {t("settings.zoom")}
  <select value={zoom.level} onchange={(e) => setZoom(LEVELS[e.currentTarget.selectedIndex]!)}>
    {#each LEVELS as level (level)}
      <option value={level}>{Math.round(level * 100)} %</option>
    {/each}
  </select>
</label>

<style>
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
  select {
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--paper);
    color: var(--ink);
    font: inherit;
  }
  .muted {
    margin: 6px 0 0;
    color: var(--muted);
    font-size: 12px;
  }
</style>
