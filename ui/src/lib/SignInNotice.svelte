<script lang="ts">
  import type { AddonView } from "./addons";
  import { t } from "./i18n.svelte";
  import { shell } from "./shell.svelte";
  import { contractOf, hide, lacking } from "./signin";

  /** Says in a view why an account's part is missing, where the user looks for it. */
  const { view }: { view: AddonView } = $props();

  let hides = $state(0);
  const accounts = $derived((void hides, lacking(view.slot, shell.accounts, localStorage)));

  function signIn(account: string) {
    shell.signIn = account;
    shell.sheet = "accounts";
  }
</script>

{#each accounts as account (account.id)}
  <div class="signin" role="status">
    <p>{t("accounts.signInNeeded", { what: t(`contract.${contractOf(view.slot)}`), account: account.name })}</p>
    <button class="primary" onclick={() => signIn(account.id)}>{t("accounts.signInAgain")}</button>
    <button aria-label={t("close")} title={t("close")} onclick={() => (hide(view.slot, account.id, localStorage), hides++)}>✕</button>
  </div>
{/each}

<style>
  .signin {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 16px;
    border-bottom: 1px solid var(--line);
    background: color-mix(in srgb, var(--accent) 12%, var(--surface));
  }
  p {
    flex: 1;
    min-width: 0;
    margin: 0;
    overflow-wrap: anywhere;
  }
  button {
    flex: none;
    border: 0;
    border-radius: 8px;
    padding: 7px 12px;
    background: transparent;
    color: var(--ink);
    font: inherit;
    cursor: pointer;
  }
  .primary {
    background: var(--accent);
    color: var(--accent-ink);
    font-weight: 600;
  }
</style>
