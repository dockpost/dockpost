/** Whether a point lies outside a box: a click on a modal dialog's backdrop targets the dialog itself. */
export const outside = (x: number, y: number, box: DOMRect) => x < box.left || x > box.right || y < box.top || y > box.bottom;

/**
 * Closes a modal dialog on a click outside it. Only a press that also starts outside counts,
 * so selecting text inside and releasing outside keeps it open.
 */
export function lightDismiss(dialog: HTMLDialogElement) {
  let started = false;
  const down = (e: PointerEvent) => (started = e.target === dialog && outside(e.clientX, e.clientY, dialog.getBoundingClientRect()));
  const click = (e: MouseEvent) => {
    if (started && e.target === dialog && outside(e.clientX, e.clientY, dialog.getBoundingClientRect())) dialog.close();
    started = false;
  };
  dialog.addEventListener("pointerdown", down);
  dialog.addEventListener("click", click);
  return {
    destroy() {
      dialog.removeEventListener("pointerdown", down);
      dialog.removeEventListener("click", click);
    },
  };
}
