/** Sets the icon through the CSSOM, which the shell's CSP allows where a style attribute is not. */
export const icon = (url: string) => (node: HTMLElement) =>
  node.style.setProperty("--icon", `url("${encodeURI(url).replaceAll('"', "%22")}")`);
