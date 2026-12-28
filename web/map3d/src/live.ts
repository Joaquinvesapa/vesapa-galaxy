/** Things that change many times per second and must not redraw React. */
export const live = {
  /** A body or a label is under the pointer: the sky waits, so that it can be clicked. */
  hover: null as string | null,
  /** Radius of each body on the screen, in CSS pixels. */
  px: new Map<string, number>(),
  /** How much each body is seen: one that stands in front of what you came to see lets you see through it. */
  fade: new Map<string, number>(),
  /** Until when the scene is drawn at full pace (performance.now): the camera is moving, or something just changed. */
  livelyUntil: 0,
  /** Asks for a frame when the scene is only drawn on demand. */
  wake: () => {},
};
