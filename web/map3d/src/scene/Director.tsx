import { useFrame, useThree } from "@react-three/fiber";
import { useEffect, useMemo, useRef } from "react";
import { MathUtils, Vector3, type Object3D, type PerspectiveCamera } from "three";
import type { Place } from "../journey";
import { inAir } from "../fleet";
import { live } from "../live";
import { get, letGo, reshape, set, subscribe } from "../store";
import { reducedMotion } from "../env";
import { avoid, Flight } from "./flight";
import { advance, allBodies, body, fitOverview, FOV, isTall, limitsOf, viewOf, type Look, type View } from "./world";
import { placeLabels, seenOf } from "./labels";

const rest = (): Look => ({ yaw: 0, pitch: 0, zoom: 1 });
const p = new Vector3();

/** On each frame, in this order: moves the sky, then the camera, then the labels. The bodies read the result. */
export default function Director() {
  const { camera, gl, scene, size, invalidate } = useThree() as never as { camera: PerspectiveCamera; gl: { domElement: HTMLCanvasElement }; scene: Object3D; size: { width: number; height: number }; invalidate: () => void };
  const flight = useMemo(() => new Flight(), []);
  const view = useMemo<View>(() => ({ pos: new Vector3(), focus: new Vector3() }), []);
  const S = useRef({ place: null as Place | null, look: rest(), want: rest(), shift: { x: 0, y: 0, vx: 0, vy: 0 }, fov: FOV, alert: false, settle: 0 });

  // The pointer turns the camera around what it is looking at. The canvas never scrolls, so nothing is blocked.
  useEffect(() => {
    const el = gl.domElement, fingers = new Map<number, { x: number; y: number }>();
    let apart = 0;
    const spread = () => { const [a, b] = [...fingers.values()]; return Math.hypot(a.x - b.x, a.y - b.y); };
    const zoom = (k: number) => {
      const lim = limitsOf(get().place), want = S.current.want;
      want.zoom = MathUtils.clamp(want.zoom * k, lim.near, lim.far);
      live.livelyUntil = performance.now() + 250;
      invalidate();
    };
    const down = (e: PointerEvent) => { if (e.button > 0) return; fingers.set(e.pointerId, { x: e.clientX, y: e.clientY }); if (fingers.size === 2) apart = spread(); };
    const move = (e: PointerEvent) => {
      if (reducedMotion.matches) invalidate(); // to underline what is under the pointer
      const f = fingers.get(e.pointerId);
      if (!f) return;
      const dx = e.clientX - f.x, dy = e.clientY - f.y;
      f.x = e.clientX; f.y = e.clientY;
      if (fingers.size === 2) { const now = spread(); if (apart > 0) zoom(apart / now); apart = now; return; }
      const lim = limitsOf(get().place), want = S.current.want, k = 3.4 / Math.min(900, el.clientHeight);
      want.yaw = MathUtils.clamp(want.yaw + dx * k, -lim.yaw, lim.yaw);
      want.pitch = MathUtils.clamp(want.pitch + dy * k * 0.75, -1.3, 1.3);
      live.livelyUntil = performance.now() + 250;
      if (Math.abs(dx) + Math.abs(dy) > 1) el.classList.add("dragging");
      invalidate();
    };
    const up = (e: PointerEvent) => { fingers.delete(e.pointerId); if (!fingers.size) el.classList.remove("dragging"); };
    const wheel = (e: WheelEvent) => { e.preventDefault(); zoom(Math.exp(MathUtils.clamp(e.deltaY, -120, 120) * 0.0014)); };
    el.addEventListener("pointerdown", down);
    el.addEventListener("wheel", wheel, { passive: false });
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
    addEventListener("pointercancel", up);
    live.wake = invalidate;
    const off = subscribe(() => { live.livelyUntil = performance.now() + 1500; S.current.settle = 40; invalidate(); });
    reducedMotion.addEventListener("change", invalidate);
    return () => {
      el.removeEventListener("pointerdown", down); el.removeEventListener("wheel", wheel);
      removeEventListener("pointermove", move); removeEventListener("pointerup", up); removeEventListener("pointercancel", up);
      reducedMotion.removeEventListener("change", invalidate);
      off();
    };
  }, [gl, invalidate]);

  useFrame((_, delta) => {
    const s = S.current, { place, alert, ready } = get(), still = reducedMotion.matches;
    const dt = Math.min(delta, 0.05), { width: w, height: h } = size;

    // The window decides the shape of the sky.
    reshape(w / h < 0.86);
    fitOverview(w, h);

    advance(dt, place, still);
    letGo();
    if (inAir()) live.livelyUntil = Math.max(live.livelyUntil, performance.now() + 250); // only while something flies

    // The panel takes a part of the window: what you are looking at moves to the middle of the rest.
    const box = document.querySelector<HTMLElement>(".panel:not([hidden])")?.getBoundingClientRect();
    const wide = !!box && box.width < w * 0.55 && box.left < w * 0.3, free = { x: 0, y: 0 };
    if (box && wide) free.x = box.right / 2 - 10;
    else if (box) free.y = -(box.height / 2) + 6;
    else if (place.kind === "central") free.y = -Math.min(110, h * 0.13);
    else if (place.kind !== "overview") free.y = isTall() ? -36 : -26;
    const aspect = (box && wide ? w - box.right : w) / (box && !wide ? h - box.height : h);

    // Look: what the person turned, with a bit of inertia.
    const k = still ? 1 : 1 - Math.exp(-9 * dt);
    const first = !s.place, moved = !first && s.place !== place;
    if (first || moved) { s.place = place; s.look = rest(); s.want = rest(); }
    s.look.yaw += (s.want.yaw - s.look.yaw) * k;
    s.look.pitch += (s.want.pitch - s.look.pitch) * k;
    s.look.zoom += (s.want.zoom - s.look.zoom) * k;
    viewOf(place, s.look, aspect, view);

    if (first) {
      // The map opens from a bit farther away.
      const open = { pos: view.pos.clone().sub(view.focus).multiplyScalar(still ? 1 : 1.55).add(view.focus), focus: view.focus };
      flight.snap(open);
      flight.step(0, open, () => {});
      if (!still) flight.leave();
    } else if (moved) {
      if (still) flight.snap(view); else flight.leave();
    }
    flight.step(dt, view, (pos) => {
      for (const b of allBodies()) {
        if (b.kind === "star") avoid(pos, b.pos, b.r * 2.1);
        else if (b.kind === "planet" || b.kind === "moon") avoid(pos, b.pos, b.r * 1.5);
      }
    });
    if (!get().arrived && flight.progress > 0.62) set({ arrived: true });

    camera.position.copy(flight.pos);
    camera.lookAt(p.copy(flight.pos).add(flight.dir));
    s.fov += (FOV + 7 * (still ? 0 : flight.rush) - s.fov) * (1 - Math.exp(-5 * dt));
    camera.fov = still ? FOV : s.fov;
    // A spring without bounce, so that changing its mind does not show either.
    const pull = (x: "x" | "y", v: "vx" | "vy") => {
      if (still) { s.shift[x] = free[x]; return; }
      const c = 10.4, a = c * c * (free[x] - s.shift[x]) - 2 * c * s.shift[v];
      s.shift[v] += a * dt; s.shift[x] += s.shift[v] * dt;
    };
    pull("x", "vx"); pull("y", "vy");
    camera.aspect = w / h;
    camera.setViewOffset(w, h, -s.shift.x, -s.shift.y, w, h);
    camera.updateMatrixWorld();

    // Whatever the person started is drawn at full pace until it ends. See Pace.
    const turning = Math.abs(s.want.yaw - s.look.yaw) + Math.abs(s.want.pitch - s.look.pitch) + Math.abs(s.want.zoom - s.look.zoom) > 1e-3;
    if (turning || flight.progress < 1 || Math.abs(s.shift.vx) + Math.abs(s.shift.vy) > 1) live.livelyUntil = Math.max(live.livelyUntil, performance.now() + 250);

    const calm = Math.abs(s.look.yaw) + Math.abs(s.look.pitch) + Math.abs(s.look.zoom - 1) < 1e-3 && Math.abs(s.shift.x) + Math.abs(s.shift.y) < 0.5;
    placeLabels(camera, w, h, dt, still, place.kind === "overview" && !box && calm && flight.progress >= 1);
    if (!ready) set({ ready: true });

    // Without movement the scene is drawn only when something changes.
    if (still) {
      const busy = Math.abs(s.want.yaw - s.look.yaw) + Math.abs(s.want.pitch - s.look.pitch) + Math.abs(s.want.zoom - s.look.zoom) > 1e-4;
      if (moved || alert !== s.alert || busy) s.settle = 40;
      if (s.settle-- > 0) invalidate();
    }
    s.alert = alert;
        // For check3d.mjs, which has to click on what is drawn: only when the address asks for it.
    if (location.search.includes("debug")) (window as never as Record<string, unknown>).galaxia = { camera, flight, get, live, scene, screen: seenOf, body, pos: (key: string) => body(key)?.pos, fade: (key: string) => live.fade.get(key) };
  }, -1);
  return null;
}
