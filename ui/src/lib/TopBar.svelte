<script lang="ts">
  import { untrack } from "svelte";

  import { filterCommands, shortcutLabel } from "./commands";
  import { listAccounts, search, searchServer } from "./core";
  import { t, wanted } from "./i18n.svelte";
  import Logo from "./Logo.svelte";
  import { type Group, type Hit, hits, type SearchResults, withServer } from "./search";
  import { deliver, shell, show as showView } from "./shell.svelte";

  /** A row of the results: a command, or something the search found. */
  interface Entry {
    id: string;
    group: "commands" | Group;
    title: string;
    detail?: string;
    shortcut?: string;
    run: () => void | Promise<void>;
    /** Running it changes the results, so they stay open. */
    stays?: boolean;
  }

  const shortcut = shortcutLabel(navigator.userAgent);

  let query = $state("");
  let selected = $state(0);
  let input: HTMLInputElement | undefined = $state();
  let returnFocus: HTMLElement | null = null;

  // Raw: a hit goes to a view through postMessage, which cannot copy a state proxy.
  let found: Hit[] = $state.raw([]);
  /** There are more emails than the results show. */
  let truncated = $state(false);
  /** The user asked for more emails for this query. */
  let more = $state(false);
  let asked = 0;
  /** Servers still searching for this query, and whether one could not. */
  let searching = $state(0);
  /** This device has not answered yet, or the servers have yet to be asked. */
  let pending = $state(false);
  let unreachable = $state(false);

  const entriesOf = (group: Group): Entry[] =>
    found.filter((hit) => hit.group === group).map((hit) => ({ ...hit, run: () => show(hit) }));

  const results: Entry[] = $derived([
    ...filterCommands(shell.commands, query).map((c) => ({ ...c, id: `command-${c.id}`, group: "commands" as const })),
    ...entriesOf("folders"),
    ...entriesOf("mail"),
    ...(!truncated || !found.some((hit) => hit.group === "mail")
      ? []
      : more
        ? [{ id: "search-more", group: "mail" as const, title: t("search.narrow"), stays: true, run: () => {} }]
        : [{ id: "search-more", group: "mail" as const, title: t("search.more"), stays: true, run: () => void (more = true) }]),
    ...entriesOf("calendar"),
    ...entriesOf("tasks"),
    ...entriesOf("contacts"),
  ]);
  const activeId = $derived(results[selected]?.id);

  $effect(() => {
    if (selected >= results.length) selected = 0;
  });

  // Searches once typing pauses; an answer to an older query is dropped.
  $effect(() => {
    const words = query.trim();
    const all = more;
    const n = ++asked;
    searching = 0;
    unreachable = false;
    // Not read back: the effect would run again whenever the search is done.
    const enough = words.length >= 2;
    pending = enough;
    if (!enough) {
      found = [];
      truncated = false;
      return;
    }
    const timer = setTimeout(async () => {
      const results = await search(words, all).catch(() => null);
      if (n !== asked) return;
      if (!results) return void (pending = false);
      showResults(results);
      // Servers get no request for every letter typed.
      serverTimer = setTimeout(() => void askServers(results, words, all, n).finally(() => n === asked && (pending = false)), 350);
    }, 150);
    let serverTimer: ReturnType<typeof setTimeout> | undefined;
    return () => {
      clearTimeout(timer);
      clearTimeout(serverTimer);
    };
  });

  /** Shows results; the selected one stays selected when others come in above it. */
  function showResults(r: SearchResults) {
    const before = untrack(() => activeId);
    found = hits(r, shell.views, wanted(), t("search.untitled"));
    truncated = r.moreEmails;
    selected = Math.max(0, results.findIndex((entry) => entry.id === before));
  }

  /** Adds what the accounts' servers find, for mail that is not on this device in full. */
  async function askServers(local: SearchResults, words: string, all: boolean, n: number) {
    if (words.length < 3 || !shell.views.some((v) => v.slot === "mail.view")) return;
    const accounts = await listAccounts().catch(() => []);
    if (n !== asked) return;
    const asking = accounts.filter((a) => a.contracts.some((c) => c.name === "mail.store" && c.enabled));
    searching = asking.length;
    for (const { id } of asking) {
      void searchServer(id, words, all)
        .then(
          (server) => {
            if (n !== asked) return;
            local = withServer(local, server);
            showResults(local);
          },
          () => n === asked && (unreachable = true),
        )
        .finally(() => n === asked && searching--);
    }
  }

  function show(hit: Hit) {
    showView(hit.view);
    deliver(hit.view, { kind: "event", name: "show", data: hit.show });
  }

  // Ctrl K, or a view asking for the palette, opens the results and moves focus here.
  $effect(() => {
    if (shell.paletteOpen && input && document.activeElement !== input) {
      returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      input.focus();
    }
  });

  function open() {
    query = "";
    more = false;
    selected = 0;
    shell.paletteOpen = true;
  }

  function close(refocus: boolean) {
    shell.paletteOpen = false;
    query = "";
    if (refocus && returnFocus) returnFocus.focus();
    else input?.blur();
    returnFocus = null;
  }

  function run(entry: Entry | undefined) {
    if (!entry) return;
    if (!entry.stays) close(true);
    void entry.run();
  }

  // The list follows the selection of the arrow keys.
  $effect(() => {
    if (shell.paletteOpen && activeId) document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
  });

  /** What narrows the search down, by the name of its string; typed or clicked. */
  const FILTERS = { from: "from:", to: "to:", subject: "subject:", in: "in:", after: "after:", attachment: "has:attachment " };

  function narrow(filter: string) {
    query = `${query.trimEnd()} ${filter}`.trimStart();
    selected = 0;
    more = false;
    input?.focus();
  }

  function onKeydown(event: KeyboardEvent) {
    const count = results.length;
    if (event.key === "ArrowDown" && count) {
      shell.paletteOpen = true;
      selected = (selected + 1) % count;
    } else if (event.key === "ArrowUp" && count) {
      selected = (selected - 1 + count) % count;
    } else if (event.key === "Enter") {
      run(results[selected]);
    } else if (event.key === "Escape") {
      close(true);
    } else {
      return;
    }
    event.preventDefault();
  }
</script>

<header class="top-bar">
  <div class="brand"><Logo size={24} /> <span>Dockpost</span></div>

  <div class="search" role="search">
    <svg class="glass" width="16" height="16" viewBox="0 0 24 24" aria-hidden="true">
      <path d="M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14ZM16 16l4 4" />
    </svg>
    <input
      bind:this={input}
      bind:value={query}
      onfocus={() => !shell.paletteOpen && open()}
      onblur={() => shell.paletteOpen && close(false)}
      oninput={() => ((selected = 0), (more = false), (shell.paletteOpen = true))}
      onkeydown={onKeydown}
      role="combobox"
      aria-label={t("palette.label")}
      aria-expanded={shell.paletteOpen}
      aria-controls="command-results"
      aria-activedescendant={shell.paletteOpen ? activeId : undefined}
      placeholder={t("palette.placeholder")}
      autocomplete="off"
      spellcheck="false"
    />
    {#if !shell.paletteOpen}<kbd aria-hidden="true">{shortcut}</kbd>{/if}
    {#if shell.paletteOpen}
      <!-- Pressing a result must not blur the input before the click runs it. -->
      <div class="results" role="presentation" onmousedown={(e) => e.preventDefault()}>
      <div class="filters" role="group" aria-label={t("search.filters")}>
        {#each Object.entries(FILTERS) as [name, filter] (name)}
          <button tabindex="-1" title={filter.trim()} onclick={() => narrow(filter)}>{t(`search.filter.${name}`)}</button>
        {/each}
      </div>
      <ul id="command-results" role="listbox" aria-label={t("palette.results")}>
        {#each results as entry, i (entry.id)}
          {#if entry.group !== results[i - 1]?.group}
            <li class="group" role="presentation">{t(`search.${entry.group}`)}</li>
          {/if}
          <!-- Keyboard selection runs through the combobox input (aria-activedescendant). -->
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <li
            id={entry.id}
            role="option"
            aria-selected={i === selected}
            onclick={() => run(entry)}
            onmousemove={() => (selected = i)}
          >
            <span class="title">{entry.title}</span>
            {#if entry.detail}<span class="detail">{entry.detail}</span>{/if}
            {#if entry.shortcut}<kbd>{entry.shortcut}</kbd>{/if}
          </li>
        {:else}
          {#if !searching && !pending}<li class="none">{t("palette.none")}</li>{/if}
        {/each}
        {#if searching || pending}
          <li class="none" role="status">{t(searching ? "search.server" : "search.running")}</li>
        {:else if unreachable}
          <li class="none" role="status">{t("search.deviceOnly")}</li>
        {/if}
      </ul>
      </div>
    {/if}
  </div>

  <button class="settings" title={t("rail.settings")} aria-label={t("rail.settings")} onclick={() => (shell.sheet = "settings")}>
    <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true">
      <path
        d="M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6ZM19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z"
      />
    </svg>
  </button>
</header>

<style>
  .top-bar {
    height: var(--top-bar);
    display: grid;
    grid-template-columns: 1fr minmax(0, 560px) 1fr;
    align-items: center;
    gap: 16px;
    padding: 0 12px 0 18px;
    border-bottom: 1px solid var(--line);
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 8px;
    font-weight: 600;
  }
  .search {
    position: relative;
    display: flex;
    align-items: center;
  }
  .glass {
    position: absolute;
    left: 10px;
    pointer-events: none;
    color: var(--muted);
  }
  input {
    width: 100%;
    padding: 6px 70px 6px 32px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--surface);
    outline: none;
  }
  input:focus {
    border-color: var(--accent);
  }
  .search > kbd {
    position: absolute;
    right: 8px;
    pointer-events: none;
    color: var(--muted);
  }
  .results {
    position: absolute;
    top: calc(100% + 6px);
    left: 0;
    right: 0;
    z-index: 10;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: 12px;
    box-shadow: var(--shadow);
    animation: rise var(--fast) var(--ease);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 6px;
    max-height: min(420px, 60vh);
    overflow-y: auto;
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--line);
  }
  .filters button {
    padding: 3px 10px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: var(--paper);
    font-size: 12px;
    cursor: pointer;
  }
  .filters button:hover {
    background: var(--hover);
  }
  li {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 12px;
    padding: 9px 12px;
    border-radius: 8px;
    cursor: pointer;
  }
  .title,
  .detail {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .detail {
    flex: none;
    max-width: 45%;
    color: var(--muted);
    font-size: 12px;
  }
  li.group {
    padding: 8px 12px 2px;
    color: var(--muted);
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    cursor: default;
  }
  li kbd {
    color: var(--muted);
    font: inherit;
    font-size: 12px;
    border: 0;
    background: none;
  }
  li[aria-selected="true"] {
    background: var(--hover);
    box-shadow: inset 3px 0 var(--accent);
  }
  .none {
    color: var(--muted);
    cursor: default;
  }
  .settings {
    justify-self: end;
    width: 36px;
    height: 36px;
    display: grid;
    place-items: center;
    border: 0;
    border-radius: var(--radius);
    background: transparent;
    color: var(--muted);
    cursor: pointer;
  }
  .settings:hover {
    background: var(--hover);
    color: var(--ink);
  }
  svg path {
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(-4px);
    }
  }
</style>
