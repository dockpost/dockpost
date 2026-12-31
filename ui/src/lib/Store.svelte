<script lang="ts">
  import { tick } from "svelte";

  import { needsConsent } from "./addons";
  import {
    type AddonSummary,
    errorMessage,
    inspectAddon,
    type InstalledAddon,
    installAddon,
    listAddons,
    openLink,
    registryDownload,
    registryImage,
    registryIndex,
    type Screenshot,
    uninstallAddon,
  } from "./core";
  import { lightDismiss } from "./dismiss";
  import { addonDescription, addonName, handles, permissionText, t } from "./i18n.svelte";
  import { icon } from "./icon";
  import { notify, shell } from "./shell.svelte";
  import { iconUrl, matching, type StoreItem, storeItems } from "./store";
  import { updateAddons } from "./updating";

  type Package = { bytes: Uint8Array; summary: AddonSummary; fromFile: boolean };
  type Page = "overview" | "changes" | "access";

  let addons: InstalledAddon[] = $state([]);
  let query = $state("");
  let selected: string | null = $state(null);
  /** In a narrow window, whether the page covers the list. */
  let reading = $state(false);
  let page: Page = $state("overview");
  /** A package that waits for the user's consent. */
  let pending = $state.raw<Package | null>(null);
  let dialog: HTMLDialogElement | undefined = $state();
  let error: string | null = $state(null);
  let registryError: string | null = $state(null);
  /** The add-on being installed or removed; "" for a package not read yet. */
  let busy: string | null = $state(null);
  /** Only its package is on the way: nothing is installed before the user agreed. */
  let fetching = $state(false);
  /** The add-on whose Remove was pressed once; a second press removes it. */
  let removing: string | null = $state(null);

  const items = $derived(
    storeItems(addons, shell.registry).map((i) => ({
      ...i,
      name: addonName(i.id, i.name),
      listing: i.listing && { ...i.listing, description: addonDescription(i.id, i.listing.description) },
    })),
  );
  const found = $derived(matching(items, query));
  const updates = $derived(found.filter((i) => i.update));
  const groups = $derived([
    { title: t("store.updates", { count: updates.length }), items: updates, updates: true },
    { title: t("registry.installed"), items: found.filter((i) => i.installed && !i.update), updates: false },
    { title: t("store.available"), items: found.filter((i) => !i.installed), updates: false },
  ]);
  const asked = $derived(pending?.summary ?? null);
  /** The listed add-on the question is about. A package from a file may only borrow a listed id, so it shows none of the listing. */
  const askedItem = $derived(pending && !pending.fromFile ? items.find((i) => i.id === pending!.summary.id) : undefined);
  /** The open page's add-on. */
  const item: StoreItem | null = $derived(items.find((i) => i.id === selected) ?? null);

  $effect(() => {
    void shell.addonsChanged;
    void refresh();
  });
  registryIndex().then(
    (index) => (shell.registry = index),
    (e) => (registryError = errorMessage(e)),
  );
  async function refresh() {
    addons = await listAddons().catch(() => []);
  }

  function open(id: string) {
    selected = id;
    reading = true;
    page = "overview";
    removing = error = null;
  }

  $effect(() => {
    if (!shell.storePick) return;
    open(shell.storePick);
    shell.storePick = null;
  });

  async function picked(event: Event & { currentTarget: HTMLInputElement }) {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (file) await offer("", () => file.arrayBuffer().then((b) => new Uint8Array(b)));
  }

  /** Shows what a package asks for, or installs it at once when it asks nothing new. */
  async function offer(id: string, read: () => Promise<Uint8Array>) {
    removing = error = null;
    busy = id;
    fetching = true;
    try {
      const bytes = await read();
      const summary = await inspectAddon(bytes);
      const found = { bytes, summary, fromFile: !id };
      fetching = false;
      if (needsConsent(summary)) await ask(found);
      else await install(found);
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = null;
      fetching = false;
    }
  }

  async function ask(found: Package) {
    pending = found;
    busy = null;
    // With its buttons drawn and enabled, the focus goes to the first of them.
    await tick();
    dialog?.showModal();
  }

  const get = (i: StoreItem) => i.release && offer(i.id, () => registryDownload(i.id, i.release!.version));

  async function install({ bytes, summary }: Package) {
    busy = summary.id;
    error = null;
    try {
      await installAddon(bytes);
      dialog?.close();
      notify(t("addons.installed", { title: summary.title, version: summary.version }));
      shell.addonsChanged++;
      await refresh();
      selected = summary.id;
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = null;
    }
  }

  /** Installs every update that asks for nothing new, then shows the first that does. */
  async function updateAll() {
    removing = error = null;
    const { done, asking, failed } = await updateAddons(items, (id) => (busy = id));
    busy = null;
    if (done.length) {
      notify(t("store.updated", { count: done.length }));
      shell.addonsChanged++;
      await refresh();
    }
    if (failed.length) error = failed.join(" ");
    if (asking) await ask({ ...asking, fromFile: false });
  }

  async function uninstall(i: StoreItem) {
    if (removing !== i.id) {
      removing = i.id;
      return;
    }
    removing = error = null;
    busy = i.id;
    try {
      await uninstallAddon(i.id);
      notify(t("addons.removed", { title: i.name }));
      shell.addonsChanged++;
      await refresh();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = null;
    }
  }

  const images = new Map<string, Promise<string>>();
  /** A screenshot in the current colours, fetched once while the store is open. */
  function image(id: string, shot: Screenshot): Promise<string> {
    const dark = getComputedStyle(document.documentElement).colorScheme === "dark";
    const file = (dark && shot.dark) || shot.light;
    const key = `${id}/${file}`;
    const known = images.get(key) ?? registryImage(id, file);
    images.set(key, known);
    return known;
  }

  const openSource = (url: string) => openLink(url).catch((e) => (error = errorMessage(e)));

  const color = (value: string) => (node: HTMLElement) => node.style.setProperty("--color", value);
  const shortKey = (key: string) => `${key.slice(0, 6)}…${key.slice(-6)}`;
</script>

{#snippet tile(i: StoreItem)}
  {@const url = iconUrl(i.listing?.icon) ?? shell.views.find((v) => v.id === i.id)?.icon}
  <span class="tile" {@attach color(i.listing?.color ?? "var(--muted)")} aria-hidden="true">
    {#if url}<span class="icon" {@attach icon(url)}></span>{:else}{i.name.slice(0, 1)}{/if}
  </span>
{/snippet}

{#snippet getButton(i: StoreItem, kind: string)}
  <button class={kind} disabled={busy !== null} aria-label={`${t(i.installed ? "store.update" : "addons.install")}: ${i.name}`} onclick={() => get(i)}>
    {t(busy === i.id ? (fetching ? "store.loading" : "setup.addons.installing") : i.installed ? "store.update" : "addons.install")}
  </button>
{/snippet}

<div class="store" class:reading>
  <aside aria-label={t("addons.title")}>
    {#if shell.setup !== null}
      <button class="ghost back" onclick={() => (shell.store = false)}>‹ {t("store.setup")}</button>
    {/if}
    <input class="find" type="search" bind:value={query} placeholder={t("store.search")} aria-label={t("store.search")} />
    {#each groups as group (group.title)}
      {#if group.items.length}
        <div class="group">
          <h2>{group.title}</h2>
          {#if group.updates}
            <button class="ghost all" disabled={busy !== null} onclick={updateAll}>{t("store.updateAll")}</button>
          {/if}
        </div>
        <ul>
          {#each group.items as i (i.id)}
            <li class:active={item?.id === i.id}>
              <button class="open" aria-current={item?.id === i.id ? "true" : undefined} onclick={() => open(i.id)}>
                {@render tile(i)}
                <span class="text">
                  <span class="name">{i.name}</span>
                  <span class="muted">{i.installed?.revoked ? t("addons.revoked") : (i.listing?.description ?? i.installed?.version)}</span>
                </span>
              </button>
              {#if i.update || (!i.installed && i.release)}{@render getButton(i, "small")}{/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/each}
    {#if registryError}
      <p class="muted" role="status">{registryError}</p>
    {:else if !shell.registry}
      <div class="skeleton" role="status" aria-label={t("registry.loading")}>
        {#each { length: 4 }, i (i)}<div><span></span><span></span></div>{/each}
      </div>
    {:else if !found.length}
      <p class="muted" role="status">{t(items.length ? "store.none" : "registry.empty")}</p>
    {/if}
    <label class="file">
      <input type="file" accept=".zip,application/zip" disabled={busy !== null} onchange={picked} />
      <span>{t("addons.fromFile")}</span>
    </label>
  </aside>

  <section class="details" aria-label={item?.name ?? t("addons.title")}>
    <div class="page">
      <button class="ghost back narrow" onclick={() => (reading = false)}>‹ {t("addons.title")}</button>
      {#if error}<p class="warning" role="alert">{error}</p>{/if}
      {#if item}
        {@const { listing, release, installed } = item}
        {@const version = installed?.version ?? release?.version}
        <header>
          {@render tile(item)}
          <div class="title">
            <h1>{item.name}</h1>
            <p class="muted">
              {[
                listing?.author && t("store.by", { author: listing.author }),
                (listing?.category === "view" || listing?.category === "account") && t(`store.${listing.category}`),
                item.update
                  ? t("store.versions", { from: installed!.version, to: release!.version })
                  : installed
                    ? t("addons.installedVersion", { version: installed.version })
                    : (version ?? t("registry.needsNewer")),
              ]
                .filter(Boolean)
                .join(" · ")}
              {#if release?.verified}<span class="verified" title={t("registry.verifiedHelp")}>{t("registry.verified")}</span>{/if}
            </p>
          </div>
          <div class="actions">
            {#if item.update || (!installed && release)}{@render getButton(item, "primary")}{/if}
            {#if installed}
              <button class="ghost remove" class:danger={removing === item.id} disabled={busy !== null} onclick={() => uninstall(item)}>
                {removing === item.id ? t("addons.confirmRemove", { title: item.name }) : t("addons.remove")}
              </button>
            {/if}
          </div>
        </header>
        {#if installed?.revoked}<p class="warning" role="alert">{t("addons.revoked")}</p>{/if}

        {#if listing}<p class="lead">{listing.description}</p>{/if}
        {#if listing || installed}
          <nav class="pages" aria-label={item.name}>
            {#each ["overview", "changes", "access"] as const as name (name)}
              <button aria-current={page === name ? "true" : undefined} onclick={() => (page = name)}>{t(`store.${name}`)}</button>
            {/each}
          </nav>
        {/if}
        {#if page === "overview"}
          {#each listing?.screenshots ?? [] as shot (shot.light)}
            {#await image(item.id, shot)}
              <div class="shot"></div>
            {:then src}
              <img class="shot" {src} alt={t("store.screenshot", { name: item.name })} />
            {:catch}
              <!-- The page reads well without its picture. -->
            {/await}
          {/each}
          {#if listing?.highlights?.length}
            <ul class="lines">{#each listing.highlights as line (line)}<li>{line}</li>{/each}</ul>
          {/if}
          {#if listing}<button class="ghost source" onclick={() => openSource(listing.source)}>{t("addons.source")}</button>{/if}
        {:else if page === "changes"}
          {#each [...(listing?.versions ?? [])].reverse().filter((v) => v.changes?.length) as v (v.version)}
            <h2>
              {v.version}
              {#if v.version === installed?.version}<span class="muted">{t("registry.installed")}</span>{/if}
            </h2>
            <ul class="lines">{#each v.changes ?? [] as line (line)}<li>{line}</li>{/each}</ul>
          {:else}
            <p class="muted">{t("store.noChanges")}</p>
          {/each}
        {:else}
          {@const permissions = installed?.permissions ?? release?.permissions ?? []}
          {@const network = installed?.network ?? release?.network ?? []}
          {@const signsIn = installed?.signsIn ?? listing?.category === "account"}
          {@const key = installed ? installed.key : listing && shortKey(listing.key)}
          <h2>{t("addons.can")}</h2>
          <ul class="lines">
            {#each permissions as p (p)}<li>{permissionText(p)}</li>{/each}
            {#each network as host (host)}<li>{t("addons.network", { host })}</li>{/each}
            {#if signsIn}<li>{handles(installed?.provides)}</li>{/if}
            {#each installed?.actions ?? [] as action (action)}<li>{t("addons.action", { action })}</li>{/each}
            {#if !permissions.length && !network.length && !signsIn}<li>{t("addons.nothing")}</li>{/if}
          </ul>
          <p class="muted">{item.id} · {key ? t("addons.signed", { key }) : t("addons.unsignedShort")}</p>
        {/if}
      {:else if items.length}
        <p class="muted">{t("store.pick")}</p>
      {/if}
    </div>
  </section>
</div>

<!-- In front of everything: an answer is needed before anything installs, wherever the button was. -->
<dialog class="consent" bind:this={dialog} use:lightDismiss onclose={() => (pending = null)} aria-labelledby="consent-title">
  {#if asked && pending}
    <div class="about">
      {#if askedItem}{@render tile(askedItem)}{/if}
      <div>
        <h2 id="consent-title">{t(asked.installed ? "addons.consentUpdate" : "addons.consent", { title: askedItem?.name ?? asked.title })}</h2>
        <p class="muted">{asked.installed ? t("addons.update", { from: asked.installed, to: asked.version }) : asked.version} · {asked.id}</p>
      </div>
    </div>
    {#if error}<p class="warning" role="alert">{error}</p>{/if}
    {#if !asked.signed}
      <p class="warning" role="alert">{t("addons.unsigned")}</p>
    {:else if asked.keyChanged}
      <p class="warning" role="alert">{t("addons.keyChanged", { key: asked.key ?? "" })}</p>
    {/if}
    <h3>{t("addons.asks")}</h3>
    <ul>
      {#each asked.permissions as p (p)}
        <li>{permissionText(p)}{#if asked.installed && asked.newPermissions.includes(p)}{" "}<em>{t("addons.new")}</em>{/if}</li>
      {/each}
      {#each asked.network as host (host)}
        <li>{t("addons.network", { host })}{#if asked.installed && asked.newNetwork.includes(host)}{" "}<em>{t("addons.new")}</em>{/if}</li>
      {/each}
      {#if asked.signsIn}<li>{handles(asked.provides)}</li>{/if}
      {#each asked.actions as action (action)}<li>{t("addons.action", { action })}</li>{/each}
      {#if !asked.permissions.length && !asked.network.length && !asked.signsIn}<li>{t("addons.nothing")}</li>{/if}
    </ul>
    {#if asked.signed && !asked.keyChanged}<p class="muted">{t("addons.signed", { key: asked.key ?? "" })}</p>{/if}
    <div class="answer">
      <button class="ghost" disabled={busy !== null} onclick={() => dialog?.close()}>{t("addons.cancel")}</button>
      <button class="primary" disabled={busy !== null} onclick={() => pending && install(pending)}>
        {t(busy ? "setup.addons.installing" : asked.installed ? "store.update" : "addons.install")}
      </button>
    </div>
  {/if}
</dialog>

<style>
  .store {
    align-self: stretch;
    justify-self: stretch;
    display: grid;
    grid-template-columns: 330px minmax(0, 1fr);
    min-height: 0;
  }
  aside {
    overflow-y: auto;
    padding: 14px 10px;
    border-right: 1px solid var(--line);
    background: var(--surface);
  }
  h1,
  h2,
  p,
  ul {
    margin: 0;
  }
  ul {
    padding: 0;
    list-style: none;
  }
  button {
    border: 0;
    border-radius: 8px;
    padding: 7px 12px;
    background: transparent;
    font: inherit;
    cursor: pointer;
  }
  button:hover {
    background: var(--hover);
  }
  button:disabled {
    opacity: 0.6;
    cursor: default;
  }
  .find {
    width: calc(100% - 8px);
    height: 36px;
    margin: 0 4px;
    padding: 0 12px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--paper);
  }
  .group {
    display: flex;
    justify-content: space-between;
    align-items: center;
    min-height: 34px;
    margin: 12px 0 2px 8px;
  }
  aside h2 {
    font-size: 13px;
    font-weight: 600;
    color: var(--muted);
  }
  .all,
  .small {
    color: var(--accent);
    font-weight: 600;
  }
  aside li:hover {
    background: var(--hover);
  }
  aside li.active {
    background: color-mix(in srgb, var(--accent) 16%, transparent);
  }
  aside li {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-right: 8px;
    border-radius: var(--radius);
  }
  .open {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 9px 8px;
    text-align: left;
  }
  .open:hover {
    background: transparent;
  }
  .text {
    min-width: 0;
  }
  .text > span {
    display: block;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .name {
    font-weight: 600;
  }
  .muted {
    color: var(--muted);
    font-size: 13px;
  }
  aside p {
    padding: 14px 8px 4px;
  }
  .small {
    flex: none;
    padding: 4px 11px;
    border: 1px solid var(--line);
    background: var(--surface);
  }
  .skeleton > div {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 9px 8px;
  }
  .skeleton span {
    width: 60%;
    height: 10px;
    border-radius: 5px;
    background: var(--line);
  }
  .skeleton span:first-child {
    flex: none;
    width: 42px;
    height: 42px;
    border-radius: 11px;
  }
  @media (prefers-reduced-motion: no-preference) {
    .skeleton {
      animation: wait 1.2s ease-in-out infinite alternate;
    }
  }
  @keyframes wait {
    to {
      opacity: 0.45;
    }
  }
  /* A white silhouette on the add-on's colour, whatever colours the file has. */
  .tile {
    flex: none;
    width: 42px;
    height: 42px;
    display: grid;
    place-items: center;
    border-radius: 11px;
    background: var(--color);
    color: #fff;
    font-size: 18px;
    font-weight: 600;
  }
  .icon {
    width: 52%;
    height: 52%;
    background: currentColor;
    mask: var(--icon) center / contain no-repeat;
  }
  .file {
    display: inline-block;
    margin: 14px 8px 0;
    color: var(--accent);
    font-size: 13px;
    cursor: pointer;
  }
  .file input {
    position: absolute;
    opacity: 0;
    width: 1px;
    height: 1px;
  }
  .file:focus-within {
    outline: 2px solid var(--accent);
    outline-offset: 3px;
    border-radius: 4px;
  }

  .details {
    overflow-y: auto;
    padding: 32px clamp(18px, 4vw, 48px) 48px;
  }
  .page {
    max-width: 820px;
    margin: 0 auto;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 20px;
  }
  header .tile {
    width: 80px;
    height: 80px;
    border-radius: 19px;
    font-size: 34px;
  }
  .title {
    flex: 1 1 220px;
    min-width: 0;
  }
  h1 {
    font-size: 24px;
    line-height: 1.25;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    gap: 6px;
  }
  .primary {
    padding: 8px 18px;
    background: var(--accent);
    color: var(--accent-ink);
    font-weight: 600;
  }
  .primary:hover {
    background: color-mix(in srgb, var(--accent) 88%, var(--ink));
  }
  .danger,
  .warning {
    color: #c0392b;
  }
  .warning {
    margin: 10px 0;
    padding: 8px 12px;
    border-radius: 8px;
    background: rgb(192 57 43 / 0.1);
  }
  .lead {
    margin-top: 20px;
    max-width: 62ch;
    font-size: 16px;
  }
  .pages {
    display: flex;
    gap: 4px;
    margin: 20px 0 18px;
    border-bottom: 1px solid var(--line);
  }
  .pages button {
    padding: 9px 14px;
    border-bottom: 2px solid transparent;
    border-radius: 8px 8px 0 0;
    color: var(--muted);
  }
  .pages button[aria-current] {
    border-color: var(--accent);
    color: var(--ink);
    font-weight: 600;
  }
  .shot {
    display: block;
    width: 100%;
    aspect-ratio: 1160 / 740;
    margin-bottom: 18px;
    object-fit: cover;
    object-position: top;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--surface);
  }
  .details h2 {
    margin: 18px 0 6px;
    font-size: 15px;
  }
  .details h2 .muted {
    margin-left: 6px;
    font-weight: 400;
  }
  .lines,
  .consent ul {
    padding-left: 18px;
    list-style: disc;
  }
  .lines li,
  .consent li {
    margin: 5px 0;
  }
  .lines + .muted {
    margin-top: 16px;
  }
  .source {
    margin: 12px 0 0 -12px;
    color: var(--accent);
  }
  .consent {
    width: min(480px, calc(100vw - 32px));
    max-height: calc(100vh - 48px);
    overflow-y: auto;
    padding: 20px 22px;
    border: 1px solid var(--line);
    border-radius: 14px;
    background: var(--surface);
    color: var(--ink);
    box-shadow: var(--shadow);
  }
  .consent::backdrop {
    background: rgb(0 0 0 / 0.18);
  }
  .consent h2 {
    font-size: 17px;
    overflow-wrap: anywhere;
  }
  .consent h3 {
    margin: 16px 0 6px;
    font-size: 15px;
  }
  .consent ul {
    margin-bottom: 14px;
  }
  .about {
    display: flex;
    align-items: center;
    gap: 14px;
  }
  .answer {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 18px;
  }
  em {
    color: var(--accent);
    font-style: normal;
    font-weight: 600;
  }
  .verified {
    margin-left: 4px;
    padding: 1px 6px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--accent);
    font-size: 12px;
  }
  .back {
    margin: 0 0 10px;
    color: var(--muted);
  }
  .narrow {
    display: none;
  }
  @media (max-width: 760px) {
    .store {
      grid-template-columns: minmax(0, 1fr);
    }
    aside {
      border-right: 0;
    }
    .details,
    .reading aside {
      display: none;
    }
    .reading .details {
      display: block;
      padding-top: 14px;
    }
    .narrow {
      display: block;
      margin-left: -12px;
    }
  }
</style>
