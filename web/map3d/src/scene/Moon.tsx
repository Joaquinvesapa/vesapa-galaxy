import { useFrame, type ThreeEvent } from "@react-three/fiber";
import { useRef } from "react";
import { BoxGeometry, Color, Group, LatheGeometry, Mesh, Quaternion, Vector2, Vector3 } from "three";
import { projectAt } from "../journey";
import { live } from "../live";
import { get, goWorker, useStore } from "../store";
import { theme } from "../theme";
import { cellsOf } from "../text";
import { needsYou, type Worker, type WorkerState } from "../types";
import { ball, ease, glowParams, OCTAVES, orbitGeometry, orbitParams, partParams, quad, smallBall, trailGeometry, trailParams, turnY, useMaterial, useShape } from "./kit";
import { NOISE } from "./glsl";
import { blocks, goalOf, moonBody } from "./world";
import { tapped } from "./pointer";

export const stateColor = (s: WorkerState): Color => {
  const T = theme();
  return { working: T.blue, needs: T.gold, error: T.love, review: T.green, stopped: T.gold }[s];
};
const SIGN: Record<WorkerState, number> = { working: 0, needs: 1, error: 2, review: 3, stopped: 4 };
/** Whoever is over is dark; who works shows its steps, and a full moon when it reports none. */
const phaseOf = (w: Worker) => (w.state === "review" || w.state === "stopped" ? 0 : w.state === "working" && w.steps ? w.steps[0] / w.steps[1] : 1);
const overPlanet = (e: ThreeEvent<MouseEvent | PointerEvent>) => e.intersections.some((i) => i.object.userData.planet);
const spin = new Quaternion(), toEye = new Vector3(), ahead = new Vector3(), face = new Quaternion();

/* The sign of a state and its frame, always facing the camera. A state is never only a color. */
const signParams = (color: Color) => ({
  uniforms: { uColor: { value: color }, uInk: { value: theme().base }, uSign: { value: 0 }, uFrame: { value: 0 }, uShow: { value: 0 } },
  vertexShader: /* glsl */ `varying vec2 vP; void main() { vP = position.xy * 2.4; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
  // Distances are in radiuses of the moon. The strokes are those of the current map.
  fragmentShader: /* glsl */ `
    uniform vec3 uColor, uInk; uniform int uSign; uniform float uFrame, uShow; varying vec2 vP;
    float seg(vec2 p, vec2 a, vec2 b) { vec2 d = b - a; return length(p - a - d * clamp(dot(p - a, d) / dot(d, d), 0.0, 1.0)); }
    void main() {
      vec2 p = vP; float e = fwidth(p.x), d = 9.0, box = 9.0; vec3 ink = uInk;
      if (uSign == 1) { d = min(seg(p, vec2(0.0, 0.52), vec2(0.0, -0.1)), length(p - vec2(0.0, -0.5)) - 0.02); box = abs(p.x) + abs(p.y) - 1.88; }
      if (uSign == 2) { d = min(seg(p, vec2(-0.36), vec2(0.36)), seg(p, vec2(-0.36, 0.36), vec2(0.36, -0.36))); box = max(abs(p.x), abs(p.y)) - 1.42; }
      if (uSign == 3) { d = min(seg(p, vec2(-0.46, -0.04), vec2(-0.12, -0.38)), seg(p, vec2(-0.12, -0.38), vec2(0.48, 0.34))); ink = uColor; }
      // It stopped without a word: two bars, and a thin diamond.
      if (uSign == 4) { d = min(seg(p, vec2(-0.24, -0.38), vec2(-0.24, 0.38)), seg(p, vec2(0.24, -0.38), vec2(0.24, 0.38))); box = abs(p.x) + abs(p.y) - 1.88; ink = uColor; }
      float s = smoothstep(0.09 + e, 0.09 - e, d);
      float w = max(min(0.045, e * 1.5), e) * (uSign == 4 ? 0.6 : 1.0), f = smoothstep(w + e, w, abs(box)) * uFrame;
      gl_FragColor = vec4(mix(uColor, ink, s), max(s, f) * uShow);
      if (gl_FragColor.a < 0.01) discard;
    }`,
  transparent: true, depthWrite: false,
});

/** Working: a bright moon with its phase. Who needs you is lit too. Who finished is dark, with its check. */
function Surface({ worker, hit }: { worker: Worker; hit: object }) {
  const T = theme(), mesh = useRef<Mesh>(null);
  const mat = useMaterial(() => ({
    defines: OCTAVES(),
    uniforms: { uColor: { value: stateColor(worker.state).clone() }, uBase: { value: T.base }, uText: { value: T.text }, uPhase: { value: phaseOf(worker) }, uDim: { value: 1 }, uDetail: { value: 0 }, uPicked: { value: 0 }, uFade: { value: 1 }, uSeed: { value: moonBody(worker._rawId).seed } },
    vertexShader: /* glsl */ `varying vec3 vObj, vN, vV; void main() { vObj = position; vec4 v = modelViewMatrix * vec4(position, 1.0); vV = -v.xyz; vN = normalMatrix * normal; gl_Position = projectionMatrix * v; }`,
    fragmentShader: /* glsl */ `
      uniform vec3 uColor, uBase, uText; uniform float uPhase, uDim, uDetail, uPicked, uSeed, uFade; varying vec3 vObj, vN, vV;
      ${NOISE}
      float craters(vec3 p, float scale) {
        vec3 q = p * scale + uSeed, c = floor(q); float h = 0.0;
        for (int x = -1; x <= 1; x++) for (int y = -1; y <= 1; y++) for (int z = -1; z <= 1; z++) {
          vec3 cell = c + vec3(x, y, z), r = hash3(cell); if (r.x > 0.6) continue;
          float d = length(q - (cell + 0.2 + 0.6 * r.zyx)) / (0.22 + 0.36 * r.y);
          h += (smoothstep(0.4, 1.0, d) - 1.0) * step(d, 1.0) * r.y + 0.3 * smoothstep(0.75, 1.0, d) * smoothstep(1.35, 1.0, d);
        }
        return h;
      }
      float relief(vec3 p) { return craters(p, 2.6) + 0.45 * craters(p + 4.0, 5.5) + 0.25 * fbm(p * 5.0); }
      void main() {
        if (uFade < 0.999 && hash1(vec3(gl_FragCoord.xy, 1.0)) > uFade) discard;
        vec3 eye = normalize(vV), n = normalize(vN);
        // A frame that looks at the camera: the phase means progress, so it reads the same from everywhere.
        vec3 right = normalize(cross(vec3(0.0, 1.0, 0.0), eye)), up = cross(eye, right);
        vec3 k = vec3(dot(n, right), dot(n, up), dot(n, eye));
        float shade = 0.0, h = 0.0;
        if (uDetail > 0.01) {
          h = relief(vObj);
          float s = 0.03;
          vec3 ex = normalize(cross(vObj, vec3(0.2, 0.9, 0.31))), ey = cross(vObj, ex);
          shade = (relief(normalize(vObj + ex * s)) - h) * 0.6 + (relief(normalize(vObj + ey * s)) - h) * 0.6;
        }
        float c = 2.0 * uPhase - 1.0, sun = dot(k, vec3(-sqrt(max(0.0, 1.0 - c * c)), 0.0, c)) + (uPhase > 0.999 ? 1.0 : 0.0);
        float e = fwidth(sun) + 0.012, lit = smoothstep(-e, e, sun + shade * 0.12 * uDetail) * step(0.001, uPhase);
        float relief_ = clamp(1.0 + shade * 0.75 * uDetail + min(0.0, h) * 0.16 * uDetail, 0.55, 1.0);
        float round_ = mix(1.0, 0.74 + 0.26 * smoothstep(0.0, 0.7, k.z), 0.75);
        vec3 day = uColor * relief_ * round_;
        vec3 night = mix(uBase, uColor, 0.075 + 0.05 * clamp(shade, -0.6, 1.0) * uDetail);
        vec3 col = mix(night, day, lit);
        // The outline of the drawing.
        float w = fwidth(k.z), rim = smoothstep(0.3 + w, 0.3 - w, k.z);
        col = mix(col, mix(uColor, uText, uPicked), rim * mix(0.9, 1.0, uPicked));
        gl_FragColor = vec4(dither(mix(uBase, col, uDim)), 1.0);
      }`,
  }));
  useFrame((_, dt) => {
    const { alert, place } = get(), w = worker, u = mat.uniforms, key = moonBody(w._rawId)?.key ?? "", px = live.px.get(key) ?? 0, over = w.state === "review" || w.state === "stopped";
    const target = stateColor(w.state);
    u.uColor.value.lerp(target, 1 - Math.exp(-6 * dt));
    u.uPhase.value = ease(u.uPhase.value, phaseOf(w), 6, dt);
    u.uFade.value = (live.fade.get(key) ?? 1) * (moonBody(w._rawId)?.show ?? 1);
    u.uDetail.value = Math.min(1, Math.max(0, (px - 10) / 45));
    u.uDim.value = ease(u.uDim.value, over ? (alert && projectAt(place) !== w._rawProject ? 0.45 : 0.9) : 1, 4, dt);
    u.uPicked.value = live.hover === key || (place.kind === "moon" && place.id === w._rawId && px < 40) ? 1 : 0;
  });
  return <mesh ref={mesh} geometry={ball()} material={mat} {...hit} />;
}

/** A verifier is a probe. The cells of its panels light up one by one with its steps. */
function Probe({ worker }: { worker: Worker }) {
  const T = theme(), group = useRef<Group>(null);
  const blue = useMaterial(() => partParams(T.blue, 0.55)), dark = useMaterial(() => partParams(T.base.clone().lerp(T.blue, 0.12), 0.7)), foil = useMaterial(() => partParams(T.blue.clone().lerp(T.base, 0.35), 0.5));
  const box = useShape(() => new BoxGeometry(1, 1, 1), []);
  const dish = useShape(() => new LatheGeometry(Array.from({ length: 9 }, (_, i) => new Vector2((i / 8) * 0.52, (i / 8) ** 2 * 0.2)), 28), []);
  const [done, total] = cellsOf(worker.state === "working", worker.steps), half = Math.ceil(total / 2);
  useFrame((_, dt) => {
    const to = get().alert ? 0.85 : 1;
    [blue, dark, foil].forEach((m) => { m.uniforms.uDim.value = ease(m.uniforms.uDim.value, to, 4, dt); });
  });
  const part = (size: [number, number, number], at: [number, number, number], m = blue, key?: string) => (
    <mesh key={key} geometry={box} material={m} scale={size} position={at} raycast={() => null} />
  );
  return (
    <group ref={group} rotation={[0.35, 0.5, -0.38]}>
      {part([0.62, 0.86, 0.62], [0, 0, 0], foil)}
      {part([0.66, 0.1, 0.66], [0, 0.2, 0])}
      {part([0.66, 0.1, 0.66], [0, -0.24, 0])}
      {part([3.9, 0.06, 0.06], [0, 0, 0])}
      {Array.from({ length: total }, (_, i) => {
        const left = i < half, k = left ? half - 1 - i : i - half, x = (left ? -1 : 1) * (0.72 + k * 0.56);
        return (
          <group key={i} position={[x, 0, 0]} rotation={[0.5, 0, 0]}>
            {part([0.5, 1.12, 0.03], [0, 0, 0])}
            {i >= done && part([0.42, 1.04, 0.05], [0, 0, 0], dark)}
            {i < done && part([0.02, 1.04, 0.05], [0, 0, 0], foil)}
          </group>
        );
      })}
      {part([0.05, 0.4, 0.05], [0, 0.6, 0])}
      <mesh geometry={dish} material={blue} position={[0, 0.72, 0]} raycast={() => null} />
      {part([0.03, 0.3, 0.03], [0, 0.9, 0])}
      <mesh geometry={smallBall()} material={blue} scale={0.05} position={[0, 1.06, 0]} raycast={() => null} />
    </group>
  );
}

/** The local orbit, the trail and the body of one worker. */
export default function Moon({ id }: { id: string }) {
  const T = theme(), worker = useStore((s) => (s.workers.get(id) ?? s.gone.get(id)?.worker)!), spot = useStore((s) => (s.plan.moons.find((m) => m.id === id) ?? s.gone.get(id)?.spot)!), m = moonBody(id);
  const at = useRef<Group>(null), path = useRef<Mesh>(null), tail = useRef<Mesh>(null), sign = useRef<Mesh>(null), glow = useRef<Mesh>(null), turn = useRef<Group>(null);
  const line = useMaterial(() => orbitParams(T.muted, 0, 0.7, 1.2, 1));
  const trail = useMaterial(() => trailParams(T.blue));
  const mark = useMaterial(() => signParams(stateColor(worker.state).clone()));
  const halo = useMaterial(() => glowParams(T.gold.clone()));
  const probe = worker.kind === "verificador", wide = Math.round((spot.r / spot.R) * (probe ? 0.6 : 1) * 500) / 500;
  const tailShape = useShape(() => trailGeometry(1, wide), [wide]);

  useFrame(({ camera, size }, dt) => {
    const { alert, place, arrived } = get(), needs = needsYou(worker), b = m, center = m.host.pos;
    at.current!.position.copy(b.pos);
    at.current!.scale.setScalar(b.r * b.size);
    const goal = goalOf(place), seen = ease(live.fade.get(m.key) ?? 1, goal && goal !== m && goal.kind === "moon" && arrived && blocks(m, camera.position, goal, 0.3) ? 0 : 1, 6, dt), there = seen * m.show;
    live.fade.set(m.key, seen);
    at.current!.visible = there > 0.02;
    // Like the real Moon, it always shows the same face to its planet.
    turn.current!.quaternion.copy(m.plane).multiply(turnY(-m.angle, spin));
    path.current!.position.copy(center);
    path.current!.quaternion.copy(m.plane);
    line.uniforms.uAxes.value.set(m.R, m.R, 0);
    line.uniforms.uHoles.value[0].set(b.pos.x, b.pos.y, b.pos.z, b.r);
    line.uniforms.uPixel.value = (2 * Math.tan((camera as never as { fov: number }).fov * Math.PI / 360)) / size.height;
    line.uniforms.uFar.value.set(camera.position.distanceTo(center), 0.6, 1);
    const mine = projectAt(place) === m.project;
    line.uniforms.uAlpha.value = ease(line.uniforms.uAlpha.value, alert && !mine ? 0.35 : 0.62, 4, dt);
    line.uniforms.uRing.value = m.ring;

    tail.current!.position.copy(center);
    tail.current!.quaternion.copy(m.plane).multiply(turnY(-m.angle, spin));
    tail.current!.scale.set(m.R, m.R, m.speed < 0 ? -m.R : m.R);
    trail.uniforms.uShow.value = ease(trail.uniforms.uShow.value, worker.state === "working" && there > 0.5 ? 1 : 0, 5, dt);
    tail.current!.visible = trail.uniforms.uShow.value > 0.01 && m.size > 0.99;

    const u = mark.uniforms, target = stateColor(worker.state);
    u.uColor.value.lerp(target, 1 - Math.exp(-6 * dt));
    u.uSign.value = SIGN[worker.state];
    u.uFrame.value = ease(u.uFrame.value, needs || worker.state === "stopped" ? 1 : 0, 6, dt);
    u.uShow.value = ease(u.uShow.value, worker.state === "working" ? 0 : alert && !needs && !mine ? 0.6 : 1, 6, dt);
    sign.current!.visible = u.uShow.value > 0.01 && there > 0.5;
    toEye.copy(camera.position).sub(b.pos).normalize();
    // In front of the moon, and shrunk so that it still covers the same part of it.
    const d = camera.position.distanceTo(b.pos), off = 1.03, r = b.r * b.size;
    sign.current!.position.copy(toEye).multiplyScalar(off);
    sign.current!.scale.setScalar((probe ? 1.9 : 2.4) * Math.max(0.1, (d - off * r) / d));
    // It faces the eye and not just the screen: away from the center, the ball would cut through it.
    face.setFromUnitVectors(ahead.set(0, 0, 1).applyQuaternion(camera.quaternion), toEye);
    sign.current!.quaternion.copy(camera.quaternion).premultiply(face);

    halo.uniforms.uColor.value.copy(target);
    halo.uniforms.uShow.value = ease(halo.uniforms.uShow.value, needs ? 1 : 0, 4, dt);
    glow.current!.visible = halo.uniforms.uShow.value > 0.01 && there > 0.5;
    turn.current!.visible = !probe || there > 0.5;
    glow.current!.quaternion.copy(camera.quaternion);
  });

  const hit = {
    onClick: (e: ThreeEvent<MouseEvent>) => { if (m.show > 0.5 && tapped(e)) goWorker(id); },
    onPointerOver: (e: ThreeEvent<PointerEvent>) => { if (m.show < 0.5) return; e.stopPropagation(); live.hover = m.key; },
    onPointerOut: () => { if (live.hover === m.key) live.hover = null; },
  };
  // The larger target around a moon never takes a click away from the planet behind it.
  const nearby = {
    ...hit,
    onClick: (e: ThreeEvent<MouseEvent>) => { if (!overPlanet(e)) hit.onClick(e); },
    onPointerOver: (e: ThreeEvent<PointerEvent>) => { if (!overPlanet(e)) hit.onPointerOver(e); },
  };
  return (
    <>
      <mesh ref={path} geometry={orbitGeometry()} material={line} frustumCulled={false} raycast={() => null} renderOrder={-2} />
      <mesh ref={tail} geometry={tailShape} material={trail} frustumCulled={false} raycast={() => null} renderOrder={3} />
      <group ref={at} userData={{ moon: id }}>
        <group ref={turn}>{probe ? <Probe worker={worker} /> : <Surface worker={worker} hit={hit} />}</group>
        <mesh geometry={smallBall()} scale={probe ? 2.2 : 1.7} visible={false} {...(probe ? hit : nearby)} />
        <mesh ref={glow} geometry={quad()} material={halo} scale={6.6} raycast={() => null} renderOrder={-3} />
        <mesh ref={sign} geometry={quad()} material={mark} raycast={() => null} renderOrder={5} />
      </group>
    </>
  );
}
