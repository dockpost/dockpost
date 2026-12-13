<script lang="ts">
  import { Button } from "@dockpost/components";
  import type { Account, Mailbox, Dockpost } from "@dockpost/sdk";
  import { slide } from "svelte/transition";

  import { type FolderSettings, NO_SETTINGS, arrange, iconOf, moveBefore, settingsKey, siblings, tree } from "./folders";
  import { errorMessage, t } from "./i18n.svelte";
  import Icon from "./Icon.svelte";
  import { ICON_NAMES, type IconName } from "./icons";

  let {
    dockpost,
    accounts,
    folders,
    open,
    onopen,
    onmarkread,
    oncompose,
  }: {
    dockpost: Dockpost;
    accounts: Account[];
    folders: Record<string, Mailbox[]>;
    open: { account: string; mailbox: string } | null;
    onopen: (account: string, mailbox: string) => void;
    onmarkread: (account: string, mailbox: string) => void;
    oncompose: () => void;
  } = $props();

  let settings: Record<string, FolderSettings> = $state({});
  let editing: string | null = $state(null);
  let picking: string | null = $state(null);
  let dragging: string | null = null;
  let error: string | null = $state(null);
  /** The folder whose context menu is open, and where. */
  let menu: { account: string; folder: Mailbox; x: number; y: number } | null = $state(null);
  let menuElement: HTMLElement | undefined = $state();

  $effect(() => {
    if (menu) menuElement?.querySelector("button")?.focus();
  });

  function openMenu(event: MouseEvent, account: string, folder: Mailbox) {
    event.preventDefault();
    // Kept inside the view, which is as far as it can draw.
    menu = { account, folder, x: Math.min(event.clientX, innerWidth - 200), y: Math.min(event.clientY, innerHeight - 130) };
  }

  function closeMenu(refocus = false) {
    const folder = menu?.folder.id;
    menu = null;
    if (refocus && folder) document.getElementById(`f-${folder}`)?.focus();
  }

  /** Runs a menu item, then closes the menu: the item reads its folder from the open menu. */
  function pick(run: () => void) {
    run();
    closeMenu(true);
  }

  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  /** Set for a moment when editing starts or ends: only then do folders slide in and out, not as they load. */
  let switching = $state(false);
  let switchTimer: ReturnType<typeof setTimeout> | undefined;

  function toggleEditing(account: string) {
    editing = editing === account ? null : account;
    picking = null;
    switching = true;
    clearTimeout(switchTimer);
    switchTimer = setTimeout(() => (switching = false), 400);
  }

  $effect(() => {
    for (const { id } of accounts) {
      if (id in settings) continue;
      settings[id] = NO_SETTINGS;
      dockpost.storage
        .get<FolderSettings>(settingsKey(id))
        .then((stored) => stored && (settings[id] = { ...NO_SETTINGS, ...stored }))
        .catch((e) => (error = errorMessage(e)));
    }
  });

  const mine = (account: string) => settings[account] ?? NO_SETTINGS;
  const arranged = (account: string) => arrange(folders[account] ?? [], mine(account));

  function save(account: string, change: Partial<FolderSettings>) {
    const next = { ...$state.snapshot(mine(account)), ...change };
    settings[account] = next;
    dockpost.storage.set(settingsKey(account), next).catch((e) => (error = errorMessage(e)));
  }

  function moveTo(account: string, id: string, before: string | null) {
    save(account, { order: moveBefore(arranged(account).map((f) => f.id), id, before) });
  }

  /** Moves a folder among its siblings; one past the last sibling puts it at the end. */
  function shift(account: string, folder: Mailbox, by: -1 | 1) {
    const order = siblings(folders[account] ?? [], mine(account), folder);
    const at = order.indexOf(folder.id);
    moveTo(account, folder.id, by === -1 ? (order[at - 1] ?? order[0]!) : (order[at + 2] ?? null));
  }

  const isFirst = (account: string, folder: Mailbox) => siblings(folders[account] ?? [], mine(account), folder)[0] === folder.id;

  function toggleExpanded(account: string, id: string) {
    const expanded = mine(account).expanded;
    save(account, { expanded: expanded.includes(id) ? expanded.filter((e) => e !== id) : [...expanded, id] });
  }

  function toggleHidden(account: string, id: string) {
    const hidden = mine(account).hidden;
    save(account, { hidden: hidden.includes(id) ? hidden.filter((h) => h !== id) : [...hidden, id] });
  }

  function setIcon(account: string, id: string, icon: IconName) {
    save(account, { icons: { ...mine(account).icons, [id]: icon } });
    picking = null;
  }
</script>

<nav aria-label={t("folders")} class:wide={editing !== null}>
  {#if accounts.length}
    <div class="compose">
      <Button variant="primary" onclick={oncompose} title="{t('command.compose')} (C)"><Icon name="compose" />{t("command.compose")}</Button>
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if accounts.length === 0}<p class="muted">{t("noAccounts")}</p>{/if}
  {#each accounts as account (account.id)}
    {@const isEditing = editing === account.id}
    {@const hidden = mine(account.id).hidden}
    <div class="account">
      <h2>{account.name}</h2>
      <button
        class="edit"
        aria-pressed={isEditing}
        aria-label={t(isEditing ? "folders.done" : "folders.edit")}
        title={t(isEditing ? "folders.done" : "folders.edit")}
        onclick={() => toggleEditing(account.id)}
      >
        <Icon name={isEditing ? "check" : "pencil"} />
      </button>
    </div>
    <ul>
      {#each tree(folders[account.id] ?? [], mine(account.id), isEditing, open?.account === account.id ? open.mailbox : null) as { folder, depth, parent, expanded, hidden, hiddenByParent } (folder.id)}
        {@const icon = iconOf(folder, mine(account.id))}
        <li
          style:--depth={depth}
          class:editing={isEditing}
          class:hidden={isEditing && hidden}
          draggable={isEditing ? "true" : undefined}
          transition:slide={{ duration: switching && !reduced ? 160 : 0 }}
          ondragstart={(e) => {
            if (!isEditing) return;
            dragging = folder.id;
            e.dataTransfer?.setData("text/plain", folder.id);
          }}
          ondragover={(e) => isEditing && e.preventDefault()}
          ondrop={(e) => {
            if (!isEditing) return;
            e.preventDefault();
            if (dragging && dragging !== folder.id) moveTo(account.id, dragging, folder.id);
            dragging = null;
          }}
        >
          {#if isEditing}
            <span class="grip" aria-hidden="true">⠿</span>
            <button
              class="icon"
              aria-label={t("folders.changeIcon", { name: folder.name })}
              aria-expanded={picking === folder.id}
              onclick={() => (picking = picking === folder.id ? null : folder.id)}
            >
              <Icon name={icon} />
            </button>
            <span class="name" title={folder.name}>{folder.name}</span>
            <button aria-label={t("folders.up", { name: folder.name })} disabled={isFirst(account.id, folder)} onclick={() => shift(account.id, folder, -1)}>↑</button>
            <button aria-label={t("folders.down", { name: folder.name })} onclick={() => shift(account.id, folder, 1)}>↓</button>
            <button
              class="eye"
              aria-pressed={hidden}
              aria-label={t(hidden ? "folders.showLabel" : "folders.hideLabel", { name: folder.name })}
              title={t(hiddenByParent ? "folders.hiddenByParent" : hidden ? "folders.show" : "folders.hide")}
              disabled={hiddenByParent}
              onclick={() => toggleHidden(account.id, folder.id)}
            >
              <Icon name={hidden ? "eyeOff" : "eye"} />
            </button>
          {:else}
            {#if parent}
              <button
                class="chevron"
                class:expanded
                aria-expanded={expanded}
                aria-label={t(expanded ? "folders.collapse" : "folders.expand", { name: folder.name })}
                onclick={() => toggleExpanded(account.id, folder.id)}
              >
                <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M4.5 2.5 8 6l-3.5 3.5" /></svg>
              </button>
            {:else}
              <span class="chevron" aria-hidden="true"></span>
            {/if}
            <button
              id="f-{folder.id}"
              class="folder"
              class:active={open?.account === account.id && open.mailbox === folder.id}
              aria-current={open?.account === account.id && open.mailbox === folder.id ? "true" : undefined}
              aria-haspopup="menu"
              onclick={() => onopen(account.id, folder.id)}
              oncontextmenu={(e) => openMenu(e, account.id, folder)}
            >
              <Icon name={icon} />
              <span class="name" title={folder.name}>{folder.name}</span>
              {#if folder.unread}<span class="count">{folder.unread}</span>{/if}
            </button>
          {/if}
        </li>
        {#if isEditing && picking === folder.id}
          <li class="picker" role="group" aria-label={t("folders.icons", { name: folder.name })}>
            {#each ICON_NAMES as name (name)}
              <button aria-label={t(`icon.${name}`)} title={t(`icon.${name}`)} aria-pressed={icon === name} onclick={() => setIcon(account.id, folder.id, name)}>
                <Icon {name} size={18} />
              </button>
            {/each}
          </li>
        {/if}
      {/each}
    </ul>
  {/each}
</nav>

{#if menu}
  {@const { account, folder } = menu}
  <div class="backdrop" role="presentation" onpointerdown={() => closeMenu()} oncontextmenu={(e) => (e.preventDefault(), closeMenu())}></div>
  <div
    class="menu"
    role="menu"
    tabindex="-1"
    aria-label={folder.name}
    bind:this={menuElement}
    style:left="{menu.x}px"
    style:top="{menu.y}px"
    onkeydown={(e) => {
      if (e.key === "Escape" || e.key === "Tab") {
        e.preventDefault();
        closeMenu(true);
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const items = [...(menuElement?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])];
        const at = items.indexOf(document.activeElement as HTMLButtonElement);
        items[(at + (e.key === "ArrowDown" ? 1 : items.length - 1)) % items.length]?.focus();
      }
    }}
  >
    <button role="menuitem" onclick={() => pick(() => onopen(account, folder.id))}>{t("folders.open")}</button>
    <button role="menuitem" disabled={!folder.unread} onclick={() => pick(() => onmarkread(account, folder.id))}>{t("folders.markRead")}</button>
    <button role="menuitem" onclick={() => pick(() => toggleEditing(account))}>{t("folders.editAll")}</button>
  </div>
{/if}

<style>
  nav {
    width: 240px;
    transition: width var(--slow, 200ms) ease;
    flex: none;
    box-sizing: border-box;
    padding: 12px 10px;
    overflow-y: auto;
    border-right: 1px solid var(--line);
    background: var(--surface);
  }
  /* The edit controls need room beside the names. */
  nav.wide {
    width: 360px;
  }
  .compose {
    display: grid;
    margin: 0 4px 14px;
  }
  .account {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: 0 0 4px 8px;
  }
  h2 {
    margin: 0;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
  }
  ul {
    list-style: none;
    margin: 0 0 16px;
    padding: 0;
  }
  li {
    display: flex;
    align-items: center;
    gap: 6px;
    border-radius: var(--radius);
    padding-left: calc(var(--depth, 0) * 14px);
  }
  button {
    all: unset;
    box-sizing: border-box;
    cursor: pointer;
    border-radius: 6px;
  }
  button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  button:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .folder {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    color: var(--muted);
  }
  .folder .name {
    color: var(--ink);
  }
  .chevron {
    flex: none;
    width: 18px;
    height: 28px;
    display: grid;
    place-items: center;
    color: var(--muted);
  }
  button.chevron:hover {
    color: var(--ink);
  }
  .chevron svg {
    transition: rotate var(--fast, 140ms) ease;
  }
  .chevron.expanded svg {
    rotate: 90deg;
  }
  .chevron path {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.6;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .folder:hover {
    background: var(--hover);
  }
  .folder.active {
    background: color-mix(in srgb, var(--accent) 18%, transparent);
    color: var(--ink);
  }
  .folder.active .name {
    font-weight: 600;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .count {
    color: var(--accent);
    font-weight: 600;
  }
  .editing {
    padding: 3px 4px 3px calc(4px + var(--depth, 0) * 14px);
    cursor: grab;
    /* The folders that show stand out a little from the hidden ones. */
    background: color-mix(in srgb, var(--accent) 7%, transparent);
    margin-bottom: 2px;
  }
  .editing.hidden {
    background: none;
  }
  .edit {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    color: var(--muted);
  }
  .edit:hover,
  .edit[aria-pressed="true"] {
    background: var(--hover);
    color: var(--ink);
  }
  .compose :global(button) {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
  }
  .editing.hidden .name,
  .editing.hidden .icon {
    opacity: 0.45;
  }
  .editing button {
    display: grid;
    place-items: center;
    padding: 3px 6px;
    color: var(--muted);
    font-size: 12px;
  }
  .editing button:hover:not(:disabled) {
    background: var(--hover);
    color: var(--ink);
  }
  .editing .icon {
    color: var(--ink);
  }
  .grip {
    color: var(--muted);
  }
  .picker {
    flex-wrap: wrap;
    gap: 2px;
    margin: 2px 0 6px 22px;
    padding: 6px;
    background: var(--paper);
    border: 1px solid var(--line);
  }
  .picker button {
    padding: 5px;
    color: var(--ink);
  }
  .picker button:hover,
  .picker button[aria-pressed="true"] {
    background: var(--hover);
  }
  .picker button[aria-pressed="true"] {
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .error {
    color: #c2362f;
    margin: 8px;
  }
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 10;
  }
  .menu {
    position: fixed;
    z-index: 11;
    min-width: 180px;
    display: flex;
    flex-direction: column;
    padding: 4px;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--radius);
    box-shadow: 0 8px 24px rgb(0 0 0 / 0.18);
  }
  .menu button {
    padding: 6px 10px;
    color: var(--ink);
  }
  .menu button:hover:not(:disabled),
  .menu button:focus-visible {
    background: var(--hover);
    outline: none;
  }
  .muted {
    color: var(--muted);
    margin: 8px;
  }
</style>
