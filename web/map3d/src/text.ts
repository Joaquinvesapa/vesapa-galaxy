/* The texts of the scene come escaped for HTML (see adaptLiveState in galaxy.js), and React writes text as it is: turned back
 * once, here, a worker called "<b>hola</b>" reads like that and inserts nothing. */
const SIGNS: Record<string, string> = { "&amp;": "&", "&lt;": "<", "&gt;": ">", "&quot;": '"', "&#39;": "'" };
export const plain = (html: string) => html.replace(/&(?:amp|lt|gt|quot|#39);/g, (sign) => SIGNS[sign]);

/** Lit cells of a probe and how many it has, as in the flat map. */
export const cellsOf = (working: boolean, steps: [number, number] | null): [number, number] => {
  if (!working) return [0, 6];
  if (!steps) return [6, 6];
  const [done, total] = steps;
  if (total <= 6) return [done, total];
  return [done <= 0 ? 0 : done >= total ? 6 : Math.max(1, Math.min(5, Math.round((done / total) * 6))), 6];
};
