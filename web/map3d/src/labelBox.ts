/* The labels that are on the page. Apart from the scene, so that the texts never wait for three.js. */

export type LabelKind = "central" | "planet" | "worker" | "band" | "dock" | "belt";
export interface Label {
  el: HTMLElement;
  kind: LabelKind;
  /** The key of its body, or the number of its orbit. */
  id: string;
  w: number;
  h: number;
  side: number;
  ox: number;
  oy: number;
  shown: boolean;
  placed: boolean;
}
export const labels = new Map<string, Label>();
const sizes = typeof ResizeObserver === "undefined" ? null : new ResizeObserver((all) => all.forEach(({ target }) => {
  const l = [...labels.values()].find((x) => x.el === target);
  if (l) { l.w = l.el.offsetWidth; l.h = l.el.offsetHeight; }
}));

export const register = (kind: LabelKind, id: string) => (el: HTMLElement | null) => {
  const key = `${kind}:${id}`;
  if (!el) return;
  el.inert = true; // nobody can click a label that has not been shown yet
  labels.set(key, { el, kind, id, w: el.offsetWidth, h: el.offsetHeight, side: 0, ox: 0, oy: 0, shown: false, placed: false });
  sizes?.observe(el);
  return () => { sizes?.unobserve(el); labels.delete(key); };
};

