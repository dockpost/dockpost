<script lang="ts">
  import { shellKey } from "@dockpost/sdk/protocol";

  import AccountsSheet from "./lib/AccountsSheet.svelte";
  import AddonFrame from "./lib/AddonFrame.svelte";
  import type { AddonView } from "./lib/addons";
  import { badgeTotal } from "./lib/badges";
  import { shortcutLabel } from "./lib/commands";
  import { installFromRegistry, listAccounts, listAddons, listAddonViews, onOpened, onWindowReturns, type RegistryIndex, registryIndex, setBadge, setDesktop } from "./lib/core";
  import { desktopSettings } from "./lib/desktop";
  import { addonName, t, wanted } from "./lib/i18n.svelte";
  import { shellCall } from "./lib/keys";
  import LinkDialog from "./lib/LinkDialog.svelte";
  import Logo from "./lib/Logo.svelte";
  import { inOrder, loadOrder } from "./lib/order";
  import Rail from "./lib/Rail.svelte";
  import SettingsSheet from "./lib/SettingsSheet.svelte";
  import ShortcutsSheet from "./lib/ShortcutsSheet.svelte";
  import SignInNotice from "./lib/SignInNotice.svelte";
  import Setup from "./lib/Setup.svelte";
  import Store from "./lib/Store.svelte";
  import { storeItems } from "./lib/store";
  import { addonsChosen, FORMERLY_BUILT_IN, finishSetup, markAddonsChosen, moveFromBuiltIn, setupPending } from "./lib/setup";
  import TopBar from "./lib/TopBar.svelte";
  import UpdateNotice from "./lib/UpdateNotice.svelte";
  import { addonUpdatesEnabled, updatesEnabled } from "./lib/updates";
  import { updateAddons } from "./lib/updating";
  import { zoom } from "./lib/zoom.svelte";
  import { deliver, notify, registerCommand, shell, show, unregisterCommands } from "./lib/shell.svelte";

  const shortcut = shortcutLabel(navigator.userAgent);

  let views: AddonView[] = $state([]);
  const back = $derived(views.find((v) => v.id === shell.back));
  /** Whether the user has been in a view since the start: a new page would lose what they do there. */
  let inUse = false;
  /** The versions installed on their own, by add-on. */
  const updated = new Map<string, string>();
  const showViews = (all: AddonView[]) => {
      // A view in use keeps running its old version until the next start.
      const running = (v: AddonView) => (inUse && updated.get(v.id) === v.version && views.find((old) => old.id === v.id)) || v;
      views = all.filter((v) => v.slot?.endsWith(".view")).map(running);
      shell.views = views;
      shell.rail = inOrder(
        views.map(({ id, title, icon }) => ({ id, title, icon })),
        loadOrder(localStorage),
      );
      if (!views.some((v) => v.id === shell.active)) {
        shell.active = (views.find((v) => v.slot === "mail.view") ?? views[0])?.id ?? null;
      }
      unregisterCommands("open-");
      for (const view of views) {
        registerCommand({
          id: `open-${view.id}`,
          get title() {
            return t("command.open", { title: addonName(view.id, view.title) });
          },
          run: () => {
            show(view.id);
          },
        });
      }
  };

  $effect(() => {
    void shell.addonsChanged;
    listAddonViews()
      .then(showViews)
      .catch(() => {});
  });

  $effect(() => {
    document.documentElement.lang = wanted();
  });

  // The store's icon counts the add-ons with a newer version; looking them up follows the updates setting.
  if (updatesEnabled(localStorage)) {
    registryIndex().then(
      async (index) => {
        if (addonUpdatesEnabled(localStorage)) await updateOnTheirOwn(index).catch(() => {});
        shell.registry = index;
      },
      () => {},
    );
  }

  /** Installs what asks for nothing new. The rest, and what failed, stays counted on the store's icon. */
  async function updateOnTheirOwn(index: RegistryIndex) {
    const { done } = await updateAddons(storeItems(await listAddons(), index), (id, version) => updated.set(id, version));
    if (!done.length) return;
    const names = done.map(({ name, version }) => `${name} ${version}`).join(", ");
    const later = inUse && done.some(({ id }) => views.some((v) => v.id === id));
    notify(t(later ? "store.updatedLater" : "store.updatedNames", { names }));
    shell.addonsChanged++;
  }
  $effect(() => {
    void shell.addonsChanged;
    const { registry } = shell;
    if (!registry) return;
    listAddons().then(
      (installed) => {
        const items = storeItems(installed, registry);
        shell.addonUpdates = items.filter((i) => i.update).length;
        // Whoever looks for "contacts" finds the add-on that brings them.
        unregisterCommands("install-");
        for (const { id, name } of items.filter((i) => !i.installed && i.release && i.listing?.recommended && i.listing.category === "view")) {
          registerCommand({
            id: `install-${id}`,
            get title() {
              return t("command.install", { title: addonName(id, name) });
            },
            run: () => {
              shell.storePick = id;
              shell.store = true;
            },
          });
        }
      },
      () => {},
    );
  });

  // Installing an add-on or a new sign-in changes what the accounts could bring.
  $effect(() => {
    void shell.addonsChanged;
    if (shell.sheet === null) listAccounts().then((accounts) => (shell.accounts = accounts), () => {});
  });

  // The app's icon adds up the views that are still installed.
  $effect(() => {
    const installed = Object.entries(shell.badges).filter(([id]) => shell.views.some((v) => v.id === id));
    setBadge(badgeTotal(Object.fromEntries(installed))).catch(() => {});
  });

  // A view closed a window of its own: the view here takes over what it handed back.
  onWindowReturns(({ view, data }) => {
    show(view);
    deliver(view, { kind: "event", name: "windowClosed", data: { data } });
  }).catch(() => {});

  // The app shows notifications and the tray itself, in the user's words.
  $effect(() => {
    void shell.desktopChanged;
    setDesktop(desktopSettings(localStorage, t, wanted())).catch(() => {});
  });

  // A click on a notification opens its message or event, as a search result does.
  onOpened((data) => {
    const view = shell.views.find((v) => v.slot === (data.kind === "event" ? "calendar.view" : "mail.view"));
    if (!view) return;
    show(view.id);
    deliver(view.id, { kind: "event", name: "show", data });
  }).catch(() => {});

  // A first start runs the setup; someone who already has accounts never sees it.
  listAccounts().then(
    (accounts) => {
      if (setupPending(localStorage, accounts.length)) shell.setup = 0;
      else {
        if (!addonsChosen(localStorage)) void moveToRegistry();
        finishSetup(localStorage);
      }
    },
    () => {},
  );

  /** Installs the add-ons an installation from before the registry came with; see moveFromBuiltIn. */
  async function moveToRegistry() {
    const installed = await listAddons().catch(() => null);
    if (!installed) return;
    let missing = FORMERLY_BUILT_IN.filter((id) => !installed.some((a) => a.id === id));
    if (missing.length) {
      try {
        const { install, unlisted } = moveFromBuiltIn(await registryIndex(), installed);
        missing = [...unlisted];
        for (const { listing, release } of install) {
          await installFromRegistry(listing.id, release.version).catch(() => missing.push(listing.id));
        }
        if (install.length) shell.addonsChanged++;
      } catch {
        // The registry is out of reach: everything wanted is still missing.
      }
    }
    if (missing.length) notify(t("migrate.failed", { names: missing.join(", ") }));
    else markAddonsChosen(localStorage);
  }

  function onKeydown(event: KeyboardEvent) {
    const call = shellKey(event);
    if (!call) return;
    event.preventDefault();
    if (call.method === "shell.palette" && shell.paletteOpen) shell.paletteOpen = false;
    else shellCall(call.method, call.params);
  }
</script>

<svelte:window onkeydown={onKeydown} onblur={() => (inUse ||= document.activeElement instanceof HTMLIFrameElement)} />

<TopBar />
<div class="shell">
  <Rail />
  <main data-dock="main" class:zooming={zoom.changing}>
    {#each views as view (`${view.id}@${view.version}`)}
      <div class="view" hidden={shell.store || shell.active !== view.id}>
        <SignInNotice {view} />
        {#if back}<button class="back" onclick={() => show(back.id)}>‹ {t("back.to", { title: addonName(back.id, back.title) })}</button>{/if}
        <div class="frame"><AddonFrame {view} /></div>
      </div>
    {:else}
      {#if !shell.store}
        <div class="empty">
          <div class="mark"><Logo size={56} /></div>
          <h1>{t("empty.title")}</h1>
          <p>{t("empty.before")} <kbd>{shortcut}</kbd> {t("empty.after")}</p>
        </div>
      {/if}
    {/each}
    {#if shell.store}<Store />{/if}
  </main>
</div>

<AccountsSheet />
<LinkDialog />
<SettingsSheet />
<ShortcutsSheet />
<UpdateNotice />
<Setup />

{#if shell.notice}
  <div class="notice" role="status">{shell.notice}</div>
{/if}

<style>
  .shell {
    height: calc(100% - var(--top-bar));
    display: flex;
  }
  main {
    position: relative;
    flex: 1;
    min-width: 0;
    display: grid;
    place-items: center;
  }
  .view {
    align-self: stretch;
    justify-self: stretch;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .view[hidden] {
    display: none;
  }
  /* WebKitGTK draws a frame that has no box as the zoom changes at twice the zoom. */
  .zooming .view[hidden] {
    position: absolute;
    inset: 0;
    display: flex;
    visibility: hidden;
  }
  .back {
    padding: 7px 16px;
    border: 0;
    border-bottom: 1px solid var(--line);
    background: var(--surface);
    color: var(--accent);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .back:hover {
    background: var(--hover);
  }
  .frame {
    flex: 1;
    min-height: 0;
  }
  .empty {
    text-align: center;
    color: var(--muted);
    animation: settle 400ms var(--ease);
  }
  .mark {
    color: var(--line);
    display: inline-block;
  }
  h1 {
    margin: 14px 0 6px;
    font-size: 17px;
    font-weight: 600;
    color: var(--ink);
  }
  p {
    margin: 0;
  }
  .notice {
    position: fixed;
    bottom: 24px;
    left: 50%;
    translate: -50% 0;
    padding: 10px 16px;
    border-radius: var(--radius);
    background: var(--ink);
    color: var(--paper);
    box-shadow: var(--shadow);
    animation: settle var(--fast) var(--ease);
  }
  @keyframes settle {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
  }
</style>
