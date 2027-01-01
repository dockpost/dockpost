<script lang="ts">
  import { tick } from "svelte";

  import { PROTOCOL, type ConnectMessage, isReady } from "@dockpost/sdk/protocol";

  import { type AddonView, checkedInvocation, type CoreCall, offeredActions, serve, tokens, viewCommands } from "./addons";
  import { badgeCount } from "./badges";
  import { addonCall, closeViewWindow, measureLog, onFilesDropped, onSyncEvents, openViewWindow } from "./core";
  import { t, viewLanguage, wanted } from "./i18n.svelte";
  import { shellCall } from "./keys";
  import { connected, deliver, registerCommand, shell, unregisterCommands, show } from "./shell.svelte";

  /** `window` is the data a view window was opened with; the main window has none. */
  let { view, window: windowData }: { view: AddonView; window?: unknown } = $props();

  let frame: HTMLIFrameElement | undefined = $state();
  let stopped = $state(false);
  let disconnect: (() => void) | undefined;
  let sendLanguage: ((language: string) => void) | undefined = $state();
  let sentLanguage = "";
  /** The files dropped last on the window were dropped on this view. */
  let gotFiles = false;
  const measure = import.meta.env.VITE_MEASURE ? measureLog : undefined;
  const created = performance.now();
  let loaded = 0;

  $effect(() => {
    const language = viewLanguage(view.languages);
    if (sendLanguage && language !== sentLanguage) sendLanguage(language);
  });

  let shown = shell.shown;
  $effect(() => {
    if (shown === shell.shown) return;
    shown = shell.shown;
    // Drawn first: what is hidden cannot take the focus.
    if (shell.active === view.id) void tick().then(() => frame?.focus());
  });

  /**
   * Connects the view when it announces itself. A second announcement means a new page
   * in the frame: the view left its page, so it is stopped, not reconnected.
   */
  function onmessage(event: MessageEvent) {
    if (!frame?.contentWindow || event.source !== frame.contentWindow || !isReady(event.data)) return;
    if (disconnect) {
      stop();
      return;
    }
    measure?.(`connect ${view.id} load=${(loaded - created).toFixed(1)} ready=${(performance.now() - created).toFixed(1)}`);
    const { port1, port2 } = new MessageChannel();
    sentLanguage = viewLanguage(view.languages);
    const connect: ConnectMessage = { type: "dockpost:connect", protocol: PROTOCOL, language: sentLanguage, window: windowData };
    // The sandboxed view has an opaque origin, so "*" is the only target that reaches it.
    frame.contentWindow.postMessage(connect, "*", [port2]);
    // A window of its own holds nothing else to focus.
    if (windowData !== undefined) frame.focus();
    const prefix = `${view.id}:`;
    // Calls to the shell itself are answered here; everything else goes to the core.
    const call: CoreCall = async (addon, method, params) => {
      if (shellCall(method, params)) return null;
      if (method === "shell.commands") {
        const commands = viewCommands(params);
        unregisterCommands(prefix);
        for (const { id, title, shortcut } of commands) {
          const run = () => {
            show(view.id);
            send({ kind: "event", name: "command", data: { id } });
          };
          registerCommand({ id: prefix + id, title, shortcut, run });
        }
        return null;
      }
      // The window shows the view that asks, never another.
      if (method === "shell.openWindow") {
        const { title, data } = (params ?? {}) as { title?: unknown; data?: unknown };
        await openViewWindow(view.id, typeof title === "string" ? title : view.title, data ?? null);
        return null;
      }
      if (method === "shell.closeWindow") {
        if (windowData === undefined) throw "shell.closeWindow works only in a window of its own";
        await closeViewWindow((params as { data?: unknown } | null)?.data ?? null);
        return null;
      }
      // Only the main window's view counts; the same view in its own windows would count twice.
      if (method === "shell.badge") {
        const count = badgeCount(params);
        if (windowData === undefined) shell.badges[view.id] = count;
        return null;
      }
      if (method === "actions.list") {
        return offeredActions(shell.views, (params as { kind?: unknown } | null)?.kind, wanted(), view.id);
      }
      // The target is shown with the data, and saves only what the user confirms there.
      if (method === "actions.invoke") {
        const { addon: target, id, data } = checkedInvocation(shell.views, params);
        show(target);
        shell.back = view.id;
        deliver(target, { kind: "event", name: "action", data: { id, data } });
        return null;
      }
      // Only the view the files were dropped on may take them.
      if (method === "mail.attach" && (params as { from?: unknown } | null)?.from === "drop" && !gotFiles) {
        throw "no files were dropped on this view";
      }
      return addonCall(addon, method, params);
    };
    const send = serve(port1, view.id, call, measure);
    const offDelivery = connected(view.id, send);
    const offDrop = onFilesDropped((count) => {
      // The view the user sees, unless a dialog lies over it.
      gotFiles = !!frame?.offsetParent && !document.querySelector("dialog[open]");
      if (gotFiles) send({ kind: "event", name: "filesDropped", data: { count } });
    });
    sendLanguage = (language) => {
      sentLanguage = language;
      send({ kind: "event", name: "language", data: { language } });
    };

    const root = document.documentElement;
    const sendTokens = () => send(tokens(getComputedStyle(root)));
    sendTokens();
    const theme = new MutationObserver(sendTokens);
    theme.observe(root, { attributes: true, attributeFilter: ["data-theme"] });
    const scheme = matchMedia("(prefers-color-scheme: dark)");
    scheme.addEventListener("change", sendTokens);
    const synced = ["mail", "calendar", "tasks", "contacts"].filter((kind) => view.permissions.includes(`${kind}:read`));
    const unsubscribe = synced.length
      ? onSyncEvents(({ account, part, error }) => {
          if (part === "progress") {
            if (synced.includes("mail")) send({ kind: "event", name: "mail.progress", data: { account } });
            return;
          }
          if (part === "newsletters") {
            if (synced.includes("mail")) send({ kind: "event", name: "mail.newsletters", data: { account, error } });
            return;
          }
          for (const kind of synced) {
            if (!part || part === kind) send({ kind: "event", name: `${kind}.synced`, data: { account, error } });
          }
        })
      : () => {};

    disconnect = () => {
      theme.disconnect();
      scheme.removeEventListener("change", sendTokens);
      unsubscribe();
      unregisterCommands(prefix);
      offDelivery();
      offDrop();
      sendLanguage = undefined;
      port1.close();
    };
  }

  function stop() {
    disconnect?.();
    stopped = true;
  }

  $effect(() => () => disconnect?.());
</script>

<svelte:window {onmessage} />

{#if stopped}
  <p class="stopped" role="alert">{t("frame.stopped", { title: view.title })}</p>
{:else}
  <iframe
    bind:this={frame}
    src={view.url}
    title={view.title}
    sandbox="allow-scripts"
    referrerpolicy="no-referrer"
    onload={() => (loaded ||= performance.now())}
  ></iframe>
{/if}

<style>
  iframe {
    width: 100%;
    height: 100%;
    border: 0;
    display: block;
  }
  .stopped {
    margin: auto;
    color: var(--muted);
  }
</style>
