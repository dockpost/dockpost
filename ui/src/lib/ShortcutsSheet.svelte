<script lang="ts">
  import { modifier } from "./commands";
  import { lightDismiss } from "./dismiss";
  import { addonName, t } from "./i18n.svelte";
  import { shell } from "./shell.svelte";

  let dialog: HTMLDialogElement | undefined = $state();

  const key = modifier(navigator.userAgent);
  const own = $derived([
    [t("shortcuts.palette"), `${key} K`],
    [t("shortcuts.panes"), "F6"],
    [t("command.zoomIn"), `${key} +`],
    [t("command.zoomOut"), `${key} −`],
    [t("command.zoomReset"), `${key} 0`],
    [t("command.shortcuts"), "?"],
  ] as const);
  /** The views' own keys, those of the view in front first. */
  const groups = $derived(
    [...shell.views]
      .sort((a, b) => Number(b.id === shell.active) - Number(a.id === shell.active))
      .map((v) => ({ title: addonName(v.id, v.title), keys: shell.commands.filter((c) => c.shortcut && c.id.startsWith(`${v.id}:`)) }))
      .filter((g) => g.keys.length),
  );

  $effect(() => {
    if (shell.sheet === "shortcuts" && dialog && !dialog.open) dialog.showModal();
  });
</script>

<dialog use:lightDismiss bind:this={dialog} onclose={() => (shell.sheet = null)} aria-labelledby="shortcuts-title">
  <header>
    <h2 id="shortcuts-title">{t("command.shortcuts")}</h2>
    <button onclick={() => dialog?.close()} aria-label={t("close")}>✕</button>
  </header>
  <dl>
    {#each own as [title, shortcut] (title)}
      <div><dt>{title}</dt><dd><kbd>{shortcut}</kbd></dd></div>
    {/each}
  </dl>
  {#each groups as group (group.title)}
    <h3>{group.title}</h3>
    <dl>
      {#each group.keys as command (command.id)}
        <div><dt>{command.title}</dt><dd><kbd>{command.shortcut}</kbd></dd></div>
      {/each}
    </dl>
  {/each}
</dialog>

<style>
  dialog {
    width: min(480px, calc(100vw - 32px));
    max-height: calc(100vh - 32px);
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
    margin-bottom: 8px;
  }
  h2 {
    margin: 0;
    font-size: 17px;
  }
  h3 {
    margin: 18px 0 4px;
    font-size: 14px;
  }
  dl {
    margin: 0;
  }
  dl div {
    display: flex;
    justify-content: space-between;
    gap: 16px;
    padding: 5px 0;
  }
  dd {
    flex: none;
    margin: 0;
  }
  button {
    border: 0;
    border-radius: 8px;
    padding: 6px 10px;
    background: transparent;
    cursor: pointer;
  }
  button:hover {
    background: var(--hover);
  }
</style>
