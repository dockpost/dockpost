<script lang="ts">
  import { Button } from "@dockpost/components";
  import type { Dockpost, RenderedMessage } from "@dockpost/sdk";

  import { type MessageWindow, sender, when } from "./format";
  import { errorMessage, t } from "./i18n.svelte";

  /** One message, alone in a window of its own. */
  let { dockpost, message }: { dockpost: Dockpost; message: MessageWindow } = $props();

  let rendered: RenderedMessage | null = $state(null);
  let error: string | null = $state(null);
  const ref = $derived({ account: message.account, email: message.email });

  async function load() {
    try {
      rendered = await dockpost.mail.message(ref);
      error = rendered ? null : t("message.gone");
    } catch (e) {
      error = errorMessage(e);
    }
  }

  async function trustSender() {
    try {
      await dockpost.mail.allowRemoteContent(ref);
      await load();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  void load();
</script>

<article aria-label={t("message")}>
  <header>
    <h1>{message.subject || t("noSubject")}</h1>
    <p class="muted">{sender(message)} · {when(message.receivedAt)}</p>
  </header>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if rendered?.remoteBlocked}
    <p class="banner">
      {t("message.remoteBlocked")}
      <Button onclick={trustSender}>{t("message.alwaysLoad", { sender: message.from[0]?.email ?? "" })}</Button>
    </p>
  {/if}
  {#if rendered}
    <iframe src={rendered.url} title={t("message.body")} sandbox="" referrerpolicy="no-referrer"></iframe>
  {/if}
</article>

<style>
  article {
    height: 100vh;
    display: flex;
    flex-direction: column;
  }
  header {
    padding: 16px 20px 8px;
    border-bottom: 1px solid var(--line);
  }
  h1 {
    margin: 0 0 4px;
    font-size: 17px;
  }
  .muted {
    margin: 0;
    color: var(--muted);
  }
  .banner {
    margin: 0;
    padding: 8px 20px;
    display: flex;
    align-items: center;
    gap: 10px;
    background: var(--surface);
    border-bottom: 1px solid var(--line);
    font-size: 13px;
  }
  .error {
    color: #c2362f;
    margin: 8px 20px;
  }
  iframe {
    flex: 1;
    width: 100%;
    border: 0;
    background: #fff;
  }
</style>
