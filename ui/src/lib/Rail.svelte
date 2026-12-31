<script lang="ts">
  import { tick } from "svelte";

  import { badgeText } from "./badges";
  import { addonName, t } from "./i18n.svelte";
  import { icon } from "./icon";
  import { inOrder, moveBefore, saveOrder } from "./order";
  import { shell, show } from "./shell.svelte";

  let dragging: string | null = $state(null);

  function move(id: string, before: string | null) {
    if (id === before) return;
    const order = moveBefore(shell.rail.map((e) => e.id), id, before);
    saveOrder(localStorage, order);
    shell.rail = inOrder(shell.rail, order);
  }

  /** Alt+Up and Alt+Down move an entry, for whoever does not drag. */
  function onkeydown(event: KeyboardEvent, i: number) {
    if (!event.altKey || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
    event.preventDefault();
    const ids = shell.rail.map((e) => e.id);
    const id = ids[i]!;
    if (event.key === "ArrowUp" && i > 0) move(id, ids[i - 1]!);
    if (event.key === "ArrowDown") move(id, ids[i + 2] ?? null);
    const button = event.currentTarget as HTMLElement;
    void tick().then(() => button.focus());
  }

</script>

<nav class="rail" aria-label={t("rail.addons")}>
  <ul>
    {#each shell.rail as entry, i (entry.id)}
      <li
        draggable="true"
        class:dragging={dragging === entry.id}
        ondragstart={(e) => {
          dragging = entry.id;
          e.dataTransfer?.setData("text/plain", entry.id);
        }}
        ondragover={(e) => e.preventDefault()}
        ondrop={(e) => {
          e.preventDefault();
          if (dragging) move(dragging, entry.id);
        }}
        ondragend={() => (dragging = null)}
      >
        <button
          class:active={!shell.store && shell.active === entry.id}
          aria-current={!shell.store && shell.active === entry.id ? "page" : undefined}
          title={addonName(entry.id, entry.title)}
          onclick={() => show(entry.id)}
          onkeydown={(e) => onkeydown(e, i)}
          aria-label={addonName(entry.id, entry.title)}
          aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
        >
          {#if entry.icon}
            <span class="icon" {@attach icon(entry.icon)} aria-hidden="true"></span>
          {:else}
            {addonName(entry.id, entry.title).slice(0, 1)}
          {/if}
          {#if shell.badges[entry.id]}
            <span class="badge" aria-label={t("rail.badge", { count: shell.badges[entry.id]! })}>{badgeText(shell.badges[entry.id]!)}</span>
          {/if}
        </button>
      </li>
    {/each}
  </ul>

  <button
    class:active={shell.store}
    aria-current={shell.store ? "page" : undefined}
    title={t("rail.addonsSheet")}
    aria-label={t("rail.addonsSheet")}
    onclick={() => (shell.store = true)}
  >
    <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
      <path d="M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 17h6M17 14v6" />
    </svg>
    {#if shell.addonUpdates}
      <span class="badge" aria-label={t("store.updates", { count: shell.addonUpdates })}>{badgeText(shell.addonUpdates)}</span>
    {/if}
  </button>
  <button title={t("rail.accounts")} aria-label={t("rail.accounts")} onclick={() => (shell.sheet = "accounts")}>
    <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
      <path d="M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM4.5 20a7.5 7.5 0 0 1 15 0" />
    </svg>
  </button>
</nav>

<style>
  .rail {
    width: var(--rail);
    flex: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 14px 0;
    border-right: 1px solid var(--line);
  }
  li.dragging {
    opacity: 0.4;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  button {
    position: relative;
    width: 40px;
    height: 40px;
    display: grid;
    place-items: center;
    border: 0;
    border-radius: var(--radius);
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    transition:
      background var(--fast) var(--ease),
      color var(--fast) var(--ease);
  }
  button:hover {
    background: var(--hover);
    color: var(--ink);
  }
  button.active {
    background: var(--accent);
    color: var(--accent-ink);
  }
  .badge {
    position: absolute;
    top: 1px;
    right: 1px;
    min-width: 16px;
    height: 16px;
    padding: 0 4px;
    box-sizing: border-box;
    border-radius: 8px;
    background: #d6453d;
    color: #fff;
    font-size: 10px;
    font-weight: 700;
    line-height: 16px;
    text-align: center;
  }
  /* A silhouette in the button's colour, like the built-in icons, whatever colours the file has. */
  .icon {
    width: 20px;
    height: 20px;
    background: currentColor;
    mask: var(--icon) center / contain no-repeat;
  }
  svg path {
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
