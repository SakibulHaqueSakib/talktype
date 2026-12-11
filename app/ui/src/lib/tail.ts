/** Sets `data-overflow` when the single child is wider than the box, so the left fade only shows when text is cut. */
export function overflowMask(node: HTMLElement) {
  const check = () => {
    const child = node.firstElementChild as HTMLElement | null;
    node.toggleAttribute("data-overflow", !!child && child.offsetWidth > node.clientWidth + 1);
  };
  const ro = new ResizeObserver(check);
  ro.observe(node);
  const mo = new MutationObserver(check);
  mo.observe(node, { childList: true, subtree: true, characterData: true });
  check();
  return {
    destroy() {
      ro.disconnect();
      mo.disconnect();
    },
  };
}
