import { useThree } from "@react-three/fiber";
import { useEffect } from "react";
import { live } from "../live";
import { page } from "../store";

/** Frames per second while something is happening, and while the sky just turns on its own. */
const LIVELY = 60, CALM = 30;

/** Decides when a frame is drawn. A screen of 200 Hz asks for 200 per second, and this sky moves too slowly to need them.
 *  It draws one of every n refreshes, always the same n, so that the movement stays even. */
export default function Pace() {
  const advance = useThree((s) => s.advance);
  useEffect(() => {
    const gaps: number[] = [];
    let id = 0, last = 0, waited = Infinity;
    const tick = (now: number) => {
      id = requestAnimationFrame(tick);
      if (last) { gaps.push(now - last); if (gaps.length > 31) gaps.shift(); }
      last = now;
      const refresh = [...gaps].sort((a, b) => a - b)[gaps.length >> 1] || 1000 / 60;
      const every = Math.max(1, Math.round(1000 / (now < live.livelyUntil ? LIVELY : CALM) / refresh));
      if (++waited < every) return;
      waited = 0;
      // Out of React nobody else would notice, and the sky would stay still for ever.
      try { advance(now / 1000); } catch (error) { cancelAnimationFrame(id); console.error(error); page().failed("broken"); }
    };
    id = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(id);
  }, [advance]);
  return null;
}
