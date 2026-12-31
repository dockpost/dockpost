import { errorText } from "@dockpost/sdk/i18n";
import type { CalendarEvent, Email } from "@dockpost/sdk";
import type { ErrorInfo } from "@dockpost/sdk/protocol";
import { Channel, invoke } from "@tauri-apps/api/core";

import type { desktopSettings } from "./desktop";
import { type AddonView, type CoreCall, isErrorInfo } from "./addons";
import { t } from "./i18n.svelte";
import type { SearchResults } from "./search";

export interface AccountView {
  id: string;
  name: string;
  server: string;
  /** The contracts it offers, such as `mail.store`, and whether the user uses each. */
  contracts: { name: string; enabled: boolean }[];
  /** The contracts it could offer once the user signs in again. */
  signInFor: string[];
  /** Whether new mail would come sooner after signing in again. */
  soonerAfterSignIn: boolean;
}

export interface MailboxView {
  name: string;
  role: string | null;
  total: number;
  unread: number;
}

export const listAccounts = () => invoke<AccountView[]>("list_accounts");

/** A server a provider can serve for an address, and the ways to sign in to it. */
export interface Service {
  provider: string;
  server: string;
  /** The server for sending, where `server` speaks IMAP and only receives. */
  smtp: string | null;
  /** The servers for calendars and contacts beside it; `server` is one of them if there is no mail. */
  caldav: string | null;
  carddav: string | null;
  /** The username the server wants, where it is known. */
  username: string | null;
  signIn: ("browser" | "password")[];
  /** Browser sign-in may need an identity provider from the user: the provider names none. */
  askIdentityProvider: boolean;
}

/** The servers the installed providers find for an email address or a server address. */
export const discoverAccount = (address: string) => invoke<Service[]>("discover_account", { address });

/** The same for servers the user names; without `smtp` or `dav`, likely ones are looked for. */
export const discoverServers = (server: string, smtp: string, dav: string) =>
  invoke<Service[]>("discover_servers", { server, smtp, dav });

/** An installed provider that accounts can be set up with. */
export interface AccountProvider {
  id: string;
  signIn: Service["signIn"];
  askIdentityProvider: boolean;
  /** It speaks IMAP and SMTP, so an account takes two servers. */
  mailServers: boolean;
}

/** The providers to pick from when discovery finds nothing. */
export const accountProviders = () => invoke<AccountProvider[]>("account_providers");

export const addAccount = (service: Service, address: string, username: string, password: string) =>
  invoke<AccountView>("add_account", {
    provider: service.provider,
    server: service.server,
    smtp: service.smtp,
    caldav: service.caldav,
    carddav: service.carddav,
    address: address.includes("@") ? address : username,
    username,
    password,
  });

export const addAccountOAuth = (service: Service, issuer: string, clientId: string, address: string) =>
  invoke<AccountView>("add_account_oauth", {
    provider: service.provider,
    server: service.server,
    issuer: issuer.trim() || null,
    clientId: clientId.trim() || null,
    loginHint: address.includes("@") ? address.trim() : null,
  });

/** Gives up the browser sign-in that `addAccountOAuth` waits for; it rejects. */
export const cancelSignIn = () => invoke<void>("cancel_sign_in");

/** The name others see on an account's messages, and the signature below them. */
export interface Identity {
  name: string;
  signature: string;
}

export const accountIdentity = (id: string) => invoke<Identity>("account_identity", { id });
export const setAccountIdentity = (id: string, identity: Identity) => invoke<void>("set_account_identity", { id, identity });

/** Switches one of an account's contracts on or off. */
export const setContract = (id: string, contract: string, enabled: boolean) =>
  invoke<void>("set_contract", { id, contract, enabled });

export const removeAccount = (id: string) => invoke<void>("remove_account", { id });

/** The cached mailboxes; the core syncs them in the background. */
export const listMailboxes = (id: string) => invoke<MailboxView[]>("list_mailboxes", { id });

/**
 * A part of one account's background sync finished, or some of its mail with more coming
 * (`progress`), or more is known about who sends newsletters. An `error` without a `part` means
 * that the sync stopped.
 */
export interface SyncEvent {
  account: string;
  part: "progress" | "mail" | "calendar" | "tasks" | "contacts" | "newsletters" | null;
  error: ErrorInfo | null;
}

const syncListeners = new Set<(event: SyncEvent) => void>();
let syncChannel: Promise<void> | undefined;

/** Hands every sync event to `listener` until the returned function is called. */
export function onSyncEvents(listener: (event: SyncEvent) => void): () => void {
  syncListeners.add(listener);
  if (!syncChannel) {
    const channel = new Channel<SyncEvent>();
    channel.onmessage = (event) => syncListeners.forEach((l) => l(event));
    syncChannel = invoke<void>("sync_events", { channel }).catch(() => {
      syncChannel = undefined;
    });
  }
  return () => syncListeners.delete(listener);
}

const dropListeners = new Set<(count: number) => void>();
let dropChannel: Promise<void> | undefined;

/** Calls `listener` with their number when files were dropped on this window and wait in the core, until the returned function is called. */
export function onFilesDropped(listener: (count: number) => void): () => void {
  dropListeners.add(listener);
  if (!dropChannel) {
    const channel = new Channel<number>();
    channel.onmessage = (count) => dropListeners.forEach((l) => l(count));
    dropChannel = invoke<void>("drop_events", { channel }).catch(() => {
      dropChannel = undefined;
    });
  }
  return () => dropListeners.delete(listener);
}

/** Writes a line to the app's terminal; only builds made with VITE_MEASURE=1 call it. */
export interface AvailableUpdate {
  version: string;
  notes: string | null;
}

/** A newer release, or null; the next call to updateInstall installs it and restarts. */
export const updateCheck = () => invoke<AvailableUpdate | null>("update_check");
export const updateInstall = () => invoke<void>("update_install");

export const measureLog = (line: string) => void invoke("measure_log", { line }).catch(() => {});

export const listAddonViews = () => invoke<AddonView[]>("list_addon_views");

/** What a package asks for, compared with the installed version. */
export interface AddonSummary {
  id: string;
  version: string;
  title: string;
  provides: string[];
  permissions: string[];
  network: string[];
  actions: string[];
  signsIn: boolean;
  installed: string | null;
  newPermissions: string[];
  newNetwork: string[];
  signed: boolean;
  key: string | null;
  keyChanged: boolean;
}

export interface InstalledAddon {
  id: string;
  version: string;
  title: string;
  /** Its author's key was revoked in the registry. */
  revoked: boolean;
  provides: string[];
  permissions: string[];
  network: string[];
  actions: string[];
  signsIn: boolean;
  /** The author's key, shortened; unsigned add-ons have none. */
  key: string | null;
}

/** A screenshot's files in the registry. */
export interface Screenshot {
  light: string;
  dark: string | null;
}

/** The add-on registry's index; see docs/decisions/0007 and 0014. */
export interface RegistryIndex {
  addons: {
    id: string;
    name: string;
    description: string;
    key: string;
    source: string;
    /** The versions this Dockpost can run; none means the add-on needs a newer Dockpost. */
    versions: { version: string; permissions: string[]; network: string[]; verified: boolean; changes?: string[] }[];
    /** The first-run setup offers it, checked. */
    recommended: boolean;
    author?: string | null;
    category?: "view" | "account" | "other" | null;
    /** An SVG, shown as a white silhouette on `color`. */
    icon?: string | null;
    color?: string | null;
    highlights?: string[];
    screenshots?: Screenshot[];
  }[];
}

export const listAddons = () => invoke<InstalledAddon[]>("list_addons");
export const inspectAddon = (bytes: Uint8Array) => invoke<AddonSummary>("inspect_addon", bytes);
export const installAddon = (bytes: Uint8Array) => invoke<void>("install_addon", bytes);
export const uninstallAddon = (id: string) => invoke<void>("uninstall_addon", { id });
export const registryIndex = () => invoke<RegistryIndex>("registry_index");
/** A listed package, already checked against the index. */
export const registryDownload = (id: string, version: string) =>
  invoke<ArrayBuffer>("registry_download", { id, version }).then((bytes) => new Uint8Array(bytes));

/** A listed screenshot as a data URL, the only kind of image from elsewhere the shell's CSP allows. */
export const registryImage = (id: string, file: string) =>
  invoke<ArrayBuffer>("registry_image", { id, file }).then(
    (bytes) =>
      new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(reader.result as string);
        reader.onerror = () => reject(reader.error);
        reader.readAsDataURL(new Blob([bytes], { type: "image/png" }));
      }),
  );

/** Installs a listed version without asking: for when the user already chose it. */
export async function installFromRegistry(id: string, version: string): Promise<void> {
  const bytes = await registryDownload(id, version);
  await inspectAddon(bytes);
  await installAddon(bytes);
}

export const addonCall: CoreCall = (addon, method, params) =>
  invoke("addon_call", { addon, method, params: params ?? null });

/** What to show for a rejected core call, in the user's language where the shell knows the code. */
export function errorMessage(error: unknown): string {
  if (typeof error === "string" || isErrorInfo(error)) return errorText(t, error);
  return t("core.unreachable");
}

export function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** A link clicked in a message, for the user to confirm before it opens. */
export interface ClickedLink {
  url: string;
  /** The domain uses international letters, which can imitate another domain. */
  lookalike: boolean;
}

/** Hands every link clicked in a message to `listener`; the latest listener wins. */
export function onLinkClicked(listener: (link: ClickedLink) => void): Promise<void> {
  const channel = new Channel<ClickedLink>();
  channel.onmessage = listener;
  return invoke<void>("link_events", { channel });
}

/** Where questions and problems are answered. */
export const HELP = "https://github.com/dockpost/dockpost/issues";

export const openLink = (url: string) => invoke<void>("open_link", { url });

/** What a window of its own shows: one view, and the data that view opened it with. */
export interface WindowAssignment {
  view: string;
  data: unknown;
}

/** This window's view, or null in the main window. */
export const windowView = () => invoke<WindowAssignment | null>("window_view");

export const openViewWindow = (view: string, title: string, data: unknown) =>
  invoke<void>("open_view_window", { view, title, data });

/** Closes this view window; its view in the main window gets `data`. */
export const closeViewWindow = (data: unknown) => invoke<void>("close_view_window", { data });

/** A view window its view closed, and what it handed back. */
export interface ClosedWindow {
  view: string;
  data: unknown;
}

/** Hands the main window every view window its view closes. */
export function onWindowReturns(listener: (closed: ClosedWindow) => void): Promise<void> {
  const channel = new Channel<ClosedWindow>();
  channel.onmessage = listener;
  return invoke<void>("window_returns", { channel });
}

export const setBadge = (count: number) => invoke<void>("set_badge", { count });

/** The user's choices for notifications and the background, with the app's words for them. */
export const setDesktop = (settings: ReturnType<typeof desktopSettings>) => invoke<void>("set_desktop", { settings });

type Opened = { kind: "email"; account: string; email: Email } | { kind: "event"; event: CalendarEvent };

/** Calls `listener` with a message or event the user opened from its notification. */
export async function onOpened(listener: (data: Opened) => void): Promise<void> {
  const channel = new Channel<Opened>();
  channel.onmessage = listener;
  await invoke("opened_events", { channel });
}

/** Ends Dockpost, also while it would run on without a window. */
export const quit = () => invoke<void>("quit");

/** The emails, folders, events, tasks and contacts on this device that contain every word of `query`. `more` asks for more emails than the first few. */
export const search = (query: string, more: boolean) => invoke<SearchResults>("search", { query, more });

/** The emails an account's server finds, whether or not they are on this device. */
export const searchServer = (account: string, query: string, more: boolean) =>
  invoke<Pick<SearchResults, "emails" | "moreEmails">>("search_server", { account, query, more });
