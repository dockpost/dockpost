<script lang="ts">
  import AddonFrame from "./lib/AddonFrame.svelte";
  import type { AddonView } from "./lib/addons";
  import { listAddonViews, type WindowAssignment } from "./lib/core";
  import { t, wanted } from "./lib/i18n.svelte";
  import LinkDialog from "./lib/LinkDialog.svelte";
  import { shell } from "./lib/shell.svelte";

  let { assignment }: { assignment: WindowAssignment } = $props();

  let view: AddonView | null | undefined = $state();

  listAddonViews().then(
    (views) => {
      view = views.find((v) => v.id === assignment.view) ?? null;
      shell.views = view ? [view] : [];
      shell.active = view?.id ?? null;
    },
    () => (view = null),
  );

  $effect(() => {
    document.documentElement.lang = wanted();
  });
</script>

{#if view}
  <main><AddonFrame {view} window={assignment.data} /></main>
{:else if view === null}
  <p class="gone" role="alert">{t("window.gone")}</p>
{/if}

<LinkDialog />

<style>
  main {
    height: 100%;
  }
  .gone {
    margin: 40px auto;
    text-align: center;
    color: var(--muted);
  }
</style>
