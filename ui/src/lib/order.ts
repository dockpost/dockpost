const KEY = "dockpost.rail";

/** The rail's order as the user dragged it, as view IDs. */
export function loadOrder(storage: Pick<Storage, "getItem">): string[] {
  try {
    const saved: unknown = JSON.parse(storage.getItem(KEY) ?? "[]");
    return Array.isArray(saved) ? saved.filter((id) => typeof id === "string") : [];
  } catch {
    return [];
  }
}

export const saveOrder = (storage: Pick<Storage, "setItem">, order: readonly string[]) =>
  storage.setItem(KEY, JSON.stringify(order));

/** `items` in the saved order; items it does not name follow in their own order. */
export function inOrder<T extends { id: string }>(items: readonly T[], saved: readonly string[]): T[] {
  const position = (item: T) => {
    const at = saved.indexOf(item.id);
    return at === -1 ? saved.length + items.indexOf(item) : at;
  };
  return [...items].sort((a, b) => position(a) - position(b));
}

/** `order` with `id` moved to where `before` is, or to the end. */
export function moveBefore(order: readonly string[], id: string, before: string | null): string[] {
  const rest = order.filter((o) => o !== id);
  const at = before === null ? -1 : rest.indexOf(before);
  return at === -1 ? [...rest, id] : [...rest.slice(0, at), id, ...rest.slice(at)];
}
