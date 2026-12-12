<script lang="ts">
  import { type Command, filterCommands, shortcutLabel } from "./commands";
  import { t } from "./i18n.svelte";
  import Logo from "./Logo.svelte";
  import { shell } from "./shell.svelte";

  const shortcut = shortcutLabel(navigator.userAgent);

  let query = $state("");
  let selected = $state(0);
  let input: HTMLInputElement | undefined = $state();
  let returnFocus: HTMLElement | null = null;

  const results = $derived(filterCommands(shell.commands, query));
  const activeId = $derived.by(() => {
    const command = results[selected];
    return command ? `command-${command.id}` : undefined;
  });

  // Ctrl K, or a view asking for the palette, opens the results and moves focus here.
  $effect(() => {
    if (shell.paletteOpen && input && document.activeElement !== input) {
      returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      input.focus();
    }
  });

  function open() {
    query = "";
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

  function run(command: Command | undefined) {
    if (!command) return;
    close(true);
    void command.run();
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
      oninput={() => ((selected = 0), (shell.paletteOpen = true))}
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
      <ul id="command-results" role="listbox" aria-label={t("palette.results")} onmousedown={(e) => e.preventDefault()}>
        {#each results as command, i (command.id)}
          <!-- Keyboard selection runs through the combobox input (aria-activedescendant). -->
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <li
            id="command-{command.id}"
            role="option"
            aria-selected={i === selected}
            onclick={() => run(command)}
            onmousemove={() => (selected = i)}
          >
            {command.title}
            {#if command.shortcut}<kbd>{command.shortcut}</kbd>{/if}
          </li>
        {:else}
          <li class="none">{t("palette.none")}</li>
        {/each}
      </ul>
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
  ul {
    position: absolute;
    top: calc(100% + 6px);
    left: 0;
    right: 0;
    z-index: 10;
    list-style: none;
    margin: 0;
    padding: 6px;
    max-height: 320px;
    overflow-y: auto;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: 12px;
    box-shadow: var(--shadow);
    animation: rise var(--fast) var(--ease);
  }
  li {
    display: flex;
    justify-content: space-between;
    padding: 9px 12px;
    border-radius: 8px;
    cursor: pointer;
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
