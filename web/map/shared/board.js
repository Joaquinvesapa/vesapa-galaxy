/* The board of a design, as pure functions: where each artboard is, the camera, and what has to be loaded
 * again. No DOM here. A camera is { x, y, s }: where the world starts on the board, and its scale. */
(function (global) {
  const GAP = 160, MIN = 0.02, MAX = 4, clamp = (x, a, b) => Math.max(a, Math.min(b, x));

  // Every artboard in a row. before: the file whose previous version stands to the left of the new one.
  const places = (artboards, before) => {
    let x = 0;
    const out = [], add = (a, was, gap) => { out.push({ file: a.file, was, x, w: a.width, h: a.height }); x += a.width + gap; };
    artboards.forEach((a) => {
      if (before === a.file && a.hasPrevious) add(a, true, GAP / 2);
      add(a, false, GAP);
    });
    return out;
  };

  // The camera that shows all of `some` places on a board of W x H, with room for the titles and the buttons.
  const fit = (some, W, H) => {
    if (!some.length) return { x: 0, y: 0, s: 1 };
    const x = Math.min(...some.map((p) => p.x)), r = Math.max(...some.map((p) => p.x + p.w)), h = Math.max(...some.map((p) => p.h));
    const s = clamp(Math.min((W - 80) / (r - x), (H - 150) / h, 1.5), MIN, MAX);
    return { s, x: (W - (r - x) * s) / 2 - x * s, y: (H - 40 - h * s) / 2 + 10 };
  };

  /* The camera to look at `some` closely: fitted, or, when they are so much taller than the board that whole they
   * would be tiny (a long page), to its width and from its top, to go down with the wheel. */
  const read = (some, W, H) => {
    if (!some.length) return fit(some, W, H);
    const x = Math.min(...some.map((p) => p.x)), r = Math.max(...some.map((p) => p.x + p.w)), h = Math.max(...some.map((p) => p.h));
    const s = clamp(Math.min((W - 80) / (r - x), 1), MIN, MAX);
    return h * s > 2 * H ? { s, x: (W - (r - x) * s) / 2 - x * s, y: 48 } : fit(some, W, H);
  };

  // Zooms by k keeping what is under (cx, cy) where it is.
  const zoomAt = (cam, k, cx, cy) => {
    const s = clamp(cam.s * k, MIN, MAX), q = s / cam.s;
    return { s, x: cx - (cx - cam.x) * q, y: cy - (cy - cam.y) * q };
  };
  const pan = (cam, dx, dy) => ({ s: cam.s, x: cam.x + dx, y: cam.y + dy });
  // ctrl + wheel, or a pinch on a touchpad: one notch never jumps too far.
  const wheelFactor = (delta) => Math.exp(-clamp(delta, -120, 120) / 300);
  // Where (x, y) falls on a rectangle of the screen, in percent with one decimal.
  const pointAt = (rect, x, y) => ({ x: +clamp(((x - rect.left) / rect.width) * 100, 0, 100).toFixed(1), y: +clamp(((y - rect.top) / rect.height) * 100, 0, 100).toFixed(1) });

  /* The screen on which a page is walked through: as wide as its artboard and as tall as the room of W x H, both
   * scaled down by s when it is wider than the room. Never taller than WALK_MAX, up to which a page knows that it
   * is on a screen and not on the board (`@media (max-height: 3000px)`). */
  const WALK_MAX = 3000;
  const walkSize = (width, W, H) => {
    const s = clamp(W / width, MIN, 1);
    return { s, w: width, h: Math.min(WALK_MAX, Math.floor(H / s)) };
  };

  const frameKey = (p) => `${p.was ? "was:" : ""}${p.file}`;
  /* What to do with the frames: loaded = Map of key -> version on screen. load = new or changed ones, drop = the
   * ones that have no place any more. Whatever is in neither stays as it is, without loading again. */
  const frames = (loaded, placed, artboards) => {
    const version = new Map(artboards.map((a) => [a.file, a.version])), keys = new Set(placed.map(frameKey));
    return {
      load: placed.filter((p) => loaded.get(frameKey(p)) !== version.get(p.file)).map(frameKey),
      drop: [...loaded.keys()].filter((k) => !keys.has(k)),
    };
  };
  // The files whose version went up since `seen` (file -> version). A new file is not a change of one.
  const changed = (seen, artboards) => artboards.filter((a) => seen.has(a.file) && seen.get(a.file) < a.version).map((a) => a.file);

  const frameUrl = (id, file, version, was) => `/design/${encodeURIComponent(id)}/${was ? "previous/" : ""}${encodeURIComponent(file)}?v=${Number(version)}`;

  // What is happening with a request: "done", "no-designer", "working" (open for change) or "arrived".
  const progress = (design, request) => {
    if (request.done) return "done";
    if (!design.designer || !design.designer.live) return "no-designer";
    const artboard = design.artboards.find((a) => a._rawFile === request._rawFile);
    return artboard && artboard.isOpen ? "working" : "arrived";
  };

  const api = { GAP, MIN, MAX, places, fit, read, zoomAt, pan, wheelFactor, pointAt, walkSize, frameKey, frames, changed, frameUrl, progress };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else global.GalaxyBoard = api;
})(typeof window !== "undefined" ? window : globalThis);
