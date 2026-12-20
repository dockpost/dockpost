<script lang="ts">
  import { isNewer, latestRelease, needsConsent } from "./addons";
  import {
    type AddonSummary,
    errorMessage,
    inspectAddon,
    type InstalledAddon,
    installAddon,
    listAddons,
    openLink,
    registryDownload,
    registryIndex,
    type RegistryIndex,
    uninstallAddon,
  } from "./core";
  import { lightDismiss } from "./dismiss";
  import { permissionText, t } from "./i18n.svelte";
  import { notify, shell } from "./shell.svelte";

  let dialog: HTMLDialogElement | undefined = $state();
  let addons: InstalledAddon[] = $state([]);
  let pending: { bytes: Uint8Array; summary: AddonSummary } | null = $state(null);
  let error: string | null = $state(null);
  let busy = $state(false);
  let registry: RegistryIndex | null = $state(null);
  let registryError: string | null = $state(null);
  /** The add-on whose Remove was pressed once; a second press removes it. */
  let removing: string | null = $state(null);
  /** The add-on whose details show instead of the lists. */
  let details: string | null = $state(null);

  $effect(() => {
    if (shell.sheet === "addons" && dialog && !dialog.open) {
      dialog.showModal();
      details = null;
      void refresh();
      registryIndex()
        .then((index) => ((registry = index), (registryError = null)))
        .catch((e) => (registryError = errorMessage(e)));
    }
  });

  async function refresh() {
    addons = await listAddons().catch(() => []);
  }

  async function picked(event: Event & { currentTarget: HTMLInputElement }) {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (file) await offer(() => file.arrayBuffer().then((b) => new Uint8Array(b)));
  }

  /** Shows what a package asks for, or installs it at once when it asks nothing new. */
  async function offer(read: () => Promise<Uint8Array>) {
    error = null;
    busy = true;
    try {
      const bytes = await read();
      const summary = await inspectAddon(bytes);
      if (needsConsent(summary)) pending = { bytes, summary };
      else await install(bytes, summary);
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  const installedVersion = (id: string) => addons.find((a) => a.id === id)?.version;

  async function install(bytes: Uint8Array, summary: AddonSummary) {
    busy = true;
    try {
      await installAddon(bytes);
      pending = null;
      notify(t("addons.installed", { title: summary.title, version: summary.version }));
      shell.addonsChanged++;
      await refresh();
    } catch (e) {
      error = errorMessage(e);
    } finally {
      busy = false;
    }
  }

  async function uninstall(addon: InstalledAddon) {
    if (removing !== addon.id) {
      removing = addon.id;
      return;
    }
    removing = null;
    error = null;
    try {
      await uninstallAddon(addon.id);
      notify(t("addons.removed", { title: addon.title }));
      shell.addonsChanged++;
      await refresh();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  /** A listing this Dockpost can install a version of. */
  const listingOf = (id: string) => registry?.addons.find((l) => l.id === id && l.versions.length);

  function openSource(url: string) {
    openLink(url).catch((e) => (error = errorMessage(e)));
  }

</script>

{#snippet action(id: string)}
  {@const addon = addons.find((a) => a.id === id)}
  {@const listing = listingOf(id)}
  {@const release = listing && latestRelease(listing)}
  {#if !addon && listing && release}
    <button class="ghost action" disabled={busy} onclick={() => offer(() => registryDownload(id, release.version))}>{t("addons.install")}</button>
  {:else if addon && listing && release && isNewer(release.version, addon.version)}
    <button class="ghost action" disabled={busy} onclick={() => offer(() => registryDownload(id, release.version))}>
      {t("registry.update", { version: release.version })}
    </button>
  {:else if addon}
    <button class="ghost action" class:danger={removing === id} onclick={() => uninstall(addon)}>
      {t(removing === id ? "addons.confirmRemove" : "addons.remove")}
    </button>
  {/if}
{/snippet}

<dialog use:lightDismiss bind:this={dialog} onclose={() => (shell.sheet = null)} aria-labelledby="addons-title">
  <header>
    <h2 id="addons-title">{t("addons.title")}</h2>
    <button class="ghost" onclick={() => dialog?.close()} aria-label={t("close")}>✕</button>
  </header>
  {#if pending}
    {@const s = pending.summary}
    <section class="consent" aria-label={t("addons.consent", { title: s.title })}>
      <strong>{s.title}</strong>
      <span class="muted">{s.installed ? t("addons.update", { from: s.installed, to: s.version }) : s.version} · {s.id}</span>
      {#if !s.signed}
        <p class="warning" role="alert">{t("addons.unsigned")}</p>
      {:else if s.keyChanged}
        <p class="warning" role="alert">{t("addons.keyChanged", { key: s.key ?? "" })}</p>
      {:else}
        <span class="muted">{t("addons.signed", { key: s.key ?? "" })}</span>
      {/if}
      <p>{t("addons.asks")}</p>
      <ul>
        {#each s.permissions as p (p)}
          <li>{permissionText(p)}{#if s.installed && s.newPermissions.includes(p)} <em>{t("addons.new")}</em>{/if}</li>
        {/each}
        {#each s.network as host (host)}
          <li>{t("addons.network", { host })}{#if s.installed && s.newNetwork.includes(host)} <em>{t("addons.new")}</em>{/if}</li>
        {/each}
        {#if s.signsIn}<li>{t("addons.signsIn")}</li>{/if}
        {#each s.actions as action (action)}<li>{t("addons.action", { action })}</li>{/each}
        {#if !s.permissions.length && !s.network.length && !s.signsIn}<li>{t("addons.nothing")}</li>{/if}
      </ul>
      <div class="buttons">
        <button class="ghost" onclick={() => (pending = null)}>{t("addons.cancel")}</button>
        <button class="primary" disabled={busy} onclick={() => pending && install(pending.bytes, pending.summary)}>
          {t("addons.install")}
        </button>
      </div>
    </section>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if details}
    {@const addon = addons.find((a) => a.id === details)}
    {@const listing = listingOf(details)}
    {@const release = listing && latestRelease(listing)}
    {@const permissions = addon?.permissions ?? release?.permissions ?? []}
    {@const network = addon?.network ?? release?.network ?? []}
    {@const key = addon?.key ?? (listing ? `${listing.key.slice(0, 6)}…${listing.key.slice(-6)}` : null)}
    <section class="details" aria-labelledby="addon-details-title">
      <button class="ghost back" onclick={() => (details = null)}>‹ {t("addons.title")}</button>
      <div class="head">
        <div>
          <h3 id="addon-details-title">{addon?.title ?? listing?.name ?? details}</h3>
          <p class="muted">
            {details} · {addon ? t("addons.installedVersion", { version: addon.version }) : release?.version}
            {#if release?.verified}<span class="verified" title={t("registry.verifiedHelp")}>{t("registry.verified")}</span>{/if}
          </p>
        </div>
        {@render action(details)}
      </div>
      {#if addon?.revoked}<p class="warning" role="alert">{t("addons.revoked")}</p>{/if}
      {#if listing?.description}<p>{listing.description}</p>{/if}
      <h4>{t("addons.can")}</h4>
      <ul class="can">
        {#each permissions as p (p)}<li>{permissionText(p)}</li>{/each}
        {#each network as host (host)}<li>{t("addons.network", { host })}</li>{/each}
        {#if addon?.signsIn}<li>{t("addons.signsIn")}</li>{/if}
        {#each addon?.actions ?? [] as action (action)}<li>{t("addons.action", { action })}</li>{/each}
        {#if !permissions.length && !network.length && !addon?.signsIn}<li>{t("addons.nothing")}</li>{/if}
      </ul>
      <h4>{t("addons.author")}</h4>
      <p class="muted">
        {#if key}{t("addons.signed", { key })}
        {:else}{t("addons.unsignedShort")}{/if}
      </p>
      {#if listing?.source}
        <button class="ghost link" onclick={() => openSource(listing.source)}>{t("addons.source")}</button>
      {/if}
    </section>
  {:else}
    <ul class="addons">
      {#each addons as addon (addon.id)}
        <li>
          <button class="open" onclick={() => (details = addon.id)}>
            <span class="name">{addon.title} <span class="muted">{addon.version}</span></span>
            {#if addon.revoked}<span class="warning" role="alert">{t("addons.revoked")}</span>{/if}
          </button>
          {@render action(addon.id)}
        </li>
      {/each}
    </ul>
    <label class="file">
      <input type="file" accept=".zip,application/zip" onchange={picked} />
      <span class="ghost">{t("addons.fromFile")}</span>
    </label>

    <h3>{t("registry.title")}</h3>
    {#if registryError}
      <p class="muted">{registryError}</p>
    {:else if !registry}
      <p class="muted">{t("registry.loading")}</p>
    {:else}
      <ul class="addons registry">
        {#each registry.addons as listing (listing.id)}
          {@const release = listing.versions.length ? latestRelease(listing) : null}
          {@const installed = installedVersion(listing.id)}
          <li>
            {#if release}
              <button class="open" onclick={() => (details = listing.id)}>
                <span class="name">
                  {listing.name} <span class="muted">{release.version}</span>
                  {#if release.verified}<span class="verified" title={t("registry.verifiedHelp")}>{t("registry.verified")}</span>{/if}
                </span>
                <span class="muted description">{listing.description}</span>
              </button>
            {:else}
              <div class="open">
                <span class="name">{listing.name}</span>
                <span class="muted description">{listing.description}</span>
              </div>
            {/if}
            {#if installed && !(release && isNewer(release.version, installed))}
              <span class="muted">{t("registry.installed")}</span>
            {:else if release}
              {@render action(listing.id)}
            {:else}
              <span class="muted">{t("registry.needsNewer")}</span>
            {/if}
          </li>
        {:else}
          <li class="muted">{t("registry.empty")}</li>
        {/each}
      </ul>
    {/if}
  {/if}
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px));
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
    margin-bottom: 16px;
  }
  h2 {
    margin: 0;
    font-size: 17px;
  }
  h3 {
    margin: 22px 0 8px;
    font-size: 14px;
  }
  .consent {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 12px;
    margin-bottom: 10px;
    border: 1px solid var(--line);
    border-radius: 10px;
    background: var(--paper);
    font-size: 13px;
  }
  .consent p {
    margin: 8px 0 0;
  }
  .consent ul {
    margin: 4px 0;
    padding-left: 18px;
  }
  em {
    color: var(--accent);
    font-style: normal;
    font-weight: 600;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .primary {
    border: 0;
    padding: 6px 12px;
    border-radius: 8px;
    background: var(--accent);
    color: var(--accent-ink);
    font: inherit;
    cursor: pointer;
  }
  .addons {
    list-style: none;
    margin: 0 0 8px;
    padding: 0;
    font-size: 13px;
  }
  .addons li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 4px 0;
  }
  .description {
    display: block;
    margin: 2px 0 0;
  }
  .open {
    all: unset;
    flex: 1;
    min-width: 0;
    padding: 4px 6px;
    margin-left: -6px;
    border-radius: 8px;
    cursor: pointer;
  }
  div.open {
    cursor: default;
  }
  button.open:hover {
    background: var(--hover);
  }
  .open:focus-visible {
    outline: 2px solid var(--accent);
  }
  .details {
    font-size: 13px;
  }
  .details .head {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 12px;
  }
  .details h3 {
    margin: 8px 0 0;
    font-size: 16px;
  }
  .details h4 {
    margin: 16px 0 4px;
    font-size: 13px;
  }
  .details .can {
    margin: 0;
    padding-left: 18px;
  }
  .back {
    margin-left: -10px;
    color: var(--muted);
  }
  .link {
    margin: 8px 0 0 -10px;
    color: var(--accent);
  }
  .open .warning {
    display: block;
  }
  .verified {
    margin-left: 4px;
    padding: 1px 6px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--accent);
    font-size: 11px;
  }
  .file {
    display: flex;
    flex-direction: column;
    font-size: 13px;
  }
  .file input {
    position: absolute;
    opacity: 0;
    width: 1px;
    height: 1px;
  }
  .file span {
    color: var(--accent);
    align-self: flex-start;
  }
  .file:focus-within span {
    outline: 2px solid var(--accent);
  }
  .warning {
    margin: 6px 0 0;
    padding: 8px 10px;
    border-radius: 8px;
    background: rgb(192 57 43 / 0.1);
    color: #c0392b;
  }
  .danger {
    color: #c0392b;
  }
  .error {
    color: #c0392b;
    font-size: 13px;
  }
  .muted {
    margin: 10px 0 0;
    color: var(--muted);
    font-size: 12px;
  }
  .ghost {
    border: 0;
    padding: 6px 10px;
    border-radius: 8px;
    background: transparent;
    color: var(--ink);
    font: inherit;
    cursor: pointer;
  }
  .ghost:hover {
    background: var(--hover);
  }
</style>
