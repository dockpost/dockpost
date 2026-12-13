/** A rail badge's text: up to 99, then "99+". */
export const badgeText = (count: number) => (count > 99 ? "99+" : String(count));

/** Checks a view's `shell.badge` call: a whole number from 0, or null for none. */
export function badgeCount(params: unknown): number {
  const count = (params as { count?: unknown } | null)?.count ?? null;
  if (count === null) return 0;
  if (!Number.isSafeInteger(count) || (count as number) < 0) throw "shell.badge takes a whole number from 0, or null";
  return count as number;
}

/** The app icon's number: every view's badge added up. */
export const badgeTotal = (badges: Record<string, number>) => Object.values(badges).reduce((sum, n) => sum + n, 0);
