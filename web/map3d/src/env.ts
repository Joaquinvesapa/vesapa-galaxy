/* What this window and this device ask for. */
const query = (q: string) => window.matchMedia(q);

export const reducedMotion = query("(prefers-reduced-motion: reduce)");
const coarse = query("(pointer: coarse)");

/** A lighter scene: fewer triangles, stars and layers of noise. */
export const lite = () => coarse.matches;

export const hasWebGL = () => {
  try {
    const gl = document.createElement("canvas").getContext("webgl2");
    gl?.getExtension("WEBGL_lose_context")?.loseContext();
    return !!gl;
  } catch {
    return false;
  }
};
