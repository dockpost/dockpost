<script lang="ts">
  import { onMount } from "svelte";

  import { errorMessage, updateCheck, updateInstall } from "./core";
  import { t } from "./i18n.svelte";
  import { shell } from "./shell.svelte";
  import { updatesEnabled } from "./updates";

  let installing = $state(false);
  let error: string | null = $state(null);

  // A failed check, such as while offline, stays quiet: the next start tries again.
  onMount(() => {
    if (updatesEnabled(localStorage)) updateCheck().then((found) => (shell.update = found), () => {});
  });

  async function install() {
    installing = true;
    error = null;
    try {
      await updateInstall();
    } catch (e) {
      error = errorMessage(e);
      installing = false;
    }
  }
</script>

{#if shell.update}
  <section class="update" aria-label={t("update.title")}>
    <p>{t("update.available", { version: shell.update.version })}</p>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="actions">
      <button onclick={() => (shell.update = null)} disabled={installing}>{t("update.later")}</button>
      <button class="primary" onclick={install} disabled={installing}>
        {installing ? t("update.installing") : t("update.install")}
      </button>
    </div>
  </section>
{/if}

<style>
  .update {
    position: fixed;
    top: calc(var(--top-bar) + 12px);
    right: 16px;
    max-width: 340px;
    padding: 12px 14px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface);
    box-shadow: var(--shadow);
    font-size: 13px;
  }
  p {
    margin: 0 0 10px;
  }
  .error {
    color: #c2362f;
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  button {
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--paper);
    color: var(--ink);
    padding: 5px 10px;
    font: inherit;
    cursor: pointer;
  }
  .primary {
    border-color: var(--accent);
    background: var(--accent);
    color: var(--accent-ink);
  }
</style>
