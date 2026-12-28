import type { ThreeEvent } from "@react-three/fiber";

/** A click that was not the end of a drag, and only for the body in front. */
export const tapped = (e: ThreeEvent<MouseEvent>) => {
  e.stopPropagation();
  return e.delta < 7;
};
