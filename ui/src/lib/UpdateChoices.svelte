<script lang="ts">
  import { t } from "./i18n.svelte";
  import { addonUpdatesEnabled, setAddonUpdatesEnabled, setUpdatesEnabled, updatesEnabled } from "./updates";

  /** The choices about updates, as the settings and the first-run setup ask for them. */
  let look = $state(updatesEnabled(localStorage));
</script>

<label>
  <input type="checkbox" bind:checked={look} onchange={() => setUpdatesEnabled(localStorage, look)} />
  {t("settings.updates")}
</label>
<label>
  <input
    type="checkbox"
    disabled={!look}
    checked={addonUpdatesEnabled(localStorage)}
    onchange={(e) => setAddonUpdatesEnabled(localStorage, e.currentTarget.checked)}
  />
  {t("settings.addonUpdates")}
</label>

<style>
  label {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 8px;
  }
  label:has(:disabled) {
    color: var(--muted);
  }
</style>
