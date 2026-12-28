import { Color } from "three";
import type { PlanetName } from "./types";

/* Colors are read once from tokens.css and planets.css, so the scene and the page can never disagree. The renderer
 * writes them as they are: no tone mapping and no conversion, so #ea9a97 in the file is #ea9a97 on the screen. */

const TOKENS = [
  "crust", "base", "surface", "overlay", "border", "selection", "text", "subtle", "muted",
  "love", "gold", "rose", "foam", "green", "blue",
] as const;
type Token = (typeof TOKENS)[number];

let probe: CanvasRenderingContext2D | null = null;
/** Any CSS color, also color-mix(), as plain sRGB numbers. */
const toColor = (css: string) => {
  probe ??= Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext("2d", { willReadFrequently: true })!;
  probe.clearRect(0, 0, 1, 1);
  probe.fillStyle = css;
  probe.fillRect(0, 0, 1, 1);
  const [r, g, b] = probe.getImageData(0, 0, 1, 1).data;
  const c = new Color();
  c.r = r / 255; c.g = g / 255; c.b = b / 255;
  return c;
};

const measure = (className: string, values: string[]) => {
  const el = document.createElement("i");
  el.className = className;
  document.body.append(el);
  const out = values.map((v) => {
    el.style.color = v;
    return toColor(getComputedStyle(el).color);
  });
  el.remove();
  return out;
};

const read = () => {
  const list = measure("", TOKENS.map((t) => `var(--${t})`));
  const tokens = Object.fromEntries(TOKENS.map((t, i) => [t, list[i]])) as Record<Token, Color>;
  const sun = measure("", [
    "color-mix(in srgb, var(--rose) 70%, var(--text))",
    "var(--rose)",
    "color-mix(in srgb, var(--rose) 78%, var(--love))",
  ]);
  const glow = Number(getComputedStyle(document.documentElement).getPropertyValue("--glow-alpha")) || 0.3;
  return { ...tokens, sun, glow };
};

let cache: ReturnType<typeof read> | null = null;
export const theme = () => (cache ??= read());

const palettes = new Map<PlanetName | "", Color[]>();
export const paletteOf = (planet: PlanetName | "") => {
  let p = palettes.get(planet);
  if (!p) {
    const cls = `pl-${(planet || "asteroide").normalize("NFD").replace(/[^\x00-\x7f]/g, "").toLowerCase()}`;
    p = measure(cls, [1, 2, 3, 4].map((i) => `var(--p${i}, var(--p3))`));
    palettes.set(planet, p);
  }
  return p;
};
