import { useFrame } from "@react-three/fiber";
import { useRef, type Ref } from "react";
import { BufferGeometry, type Camera, ConeGeometry, DoubleSide, Euler, ExtrudeGeometry, Float32BufferAttribute, Group, LatheGeometry, Mesh, Quaternion, Shape, Vector2, Vector3 } from "three";
import { reducedMotion } from "../env";
import { clock, dock, hangar, HANGAR, MODELS, seenAt, shipAt } from "../fleet";
import { live } from "../live";
import { get, page, useStore } from "../store";
import { theme } from "../theme";
import { ease, partParams, quad, shared, smallBall, useMaterial, useShape } from "./kit";
import { body, DOCK, planetBody, ships } from "./world";
import { tapped } from "./pointer";

type Model = (typeof MODELS)[number];
const none = () => null;

const lathe = (key: string, pts: [number, number][]) => shared(key, () => new LatheGeometry(pts.map(([r, z]) => new Vector2(r, z)), 36).rotateX(Math.PI / 2));
const plate = (key: string, pts: [number, number][], depth: number) => shared(key, () =>
  new ExtrudeGeometry(new Shape(pts.map(([x, y]) => new Vector2(x, y))), { depth, bevelEnabled: false }).translate(0, 0, -depth / 2).rotateX(Math.PI / 2));
const SHAPES = {
  rocket: () => ({
    body: lathe("rocket", [[0, -0.8], [0.28, -0.8], [0.37, -0.45], [0.42, -0.05], [0.38, 0.35], [0.24, 0.75], [0.09, 1.02], [0, 1.1]]),
    fin: plate("rocket fin", [[0.3, -0.18], [0.82, -1], [0.72, -1.06], [0.3, -0.76]], 0.07), flaps: null,
    bell: lathe("rocket bell", [[0.12, -0.8], [0.22, -0.98], [0.2, -0.98], [0.1, -0.8]]),
  }),
  steel: () => ({
    body: lathe("steel", [[0, -1.3], [0.33, -1.3], [0.33, 0.55], [0.28, 0.95], [0.17, 1.28], [0.05, 1.5], [0, 1.53]]),
    fin: plate("steel fin", [[0.3, -0.45], [0.72, -0.9], [0.72, -1.3], [0.3, -1.3]], 0.06), flaps: plate("steel flaps", [[0.28, 0.9], [0.52, 0.62], [0.52, 0.4], [0.3, 0.4]], 0.05),
    bell: lathe("steel bell", [[0.2, -1.3], [0.26, -1.44], [0.24, -1.44], [0.18, -1.3]]),
  }),
};

/** Two ships of the fleet, now with volume. The nose looks to +Z. */
function Craft({ model, dim = 1 }: { model: Model; dim?: number }) {
  const T = theme();
  const hull = useMaterial(() => partParams(T.text, 0.42)), fin = useMaterial(() => partParams(T.subtle, 0.45)), dark = useMaterial(() => partParams(T.base, 1)), shade = useMaterial(() => partParams(T.muted, 0.5));
  const shapes = SHAPES[model]();
  useFrame((_, dt) => {
    [hull, fin, shade].forEach((m) => { m.uniforms.uDim.value = ease(m.uniforms.uDim.value, dim, 4, dt); });
  });
  const turns = model === "rocket" ? [0, 120, 240] : [0, 180];
  return (
    <>
      <mesh geometry={shapes.body} material={hull} raycast={none} />
      <mesh geometry={shapes.bell} material={shade} raycast={none} />
      {turns.map((d) => <mesh key={d} geometry={shapes.fin} material={fin} rotation={[0, 0, (d * Math.PI) / 180]} raycast={none} />)}
      {shapes.flaps && turns.map((d) => <mesh key={`f${d}`} geometry={shapes.flaps!} material={fin} rotation={[0, 0, (d * Math.PI) / 180]} raycast={none} />)}
      {model === "rocket" && [90, 270].map((d) => (
        <group key={d} rotation={[0, 0, (d * Math.PI) / 180]}>
          <mesh geometry={smallBall()} material={dark} position={[0.33, 0, 0.32]} scale={[0.07, 0.14, 0.14]} raycast={none} />
        </group>
      ))}
      {model === "steel" && [-0.8, -0.3, 0.2].map((z) => <mesh key={z} geometry={smallBall()} material={shade} position={[0, 0, z]} scale={[0.337, 0.337, 0.018]} raycast={none} />)}
    </>
  );
}

const AT_DOCK = new Euler(-Math.PI / 2 + 0.25, 0.35, 0), docked = new Quaternion().setFromEuler(AT_DOCK), SIZE = 0.92;
const nose = new Vector3(0, 0, 1), ahead = new Vector3(), lean = new Quaternion(), LINKS = 40;

/** It keeps a readable size from far away, like the stars of today. */
const sizeOf = (camera: Camera, at: Vector3) => Math.max(SIZE, Math.min(1.9, camera.position.distanceTo(at) * 0.0095));

/** What the engines leave behind, all in one shape: a ribbon over the way that each ship has just flown, which always shows its wide
 *  side. Brighter where the engine pushed, and thinner with age. */
function Trails() {
  const T = theme(), mesh = useRef<Mesh>(null), alert = useStore((s) => s.alert);
  const shape = useShape(() => {
    const g = new BufferGeometry(), all = HANGAR * LINKS, twice = (make: (n: number, side: number) => number) => Array.from({ length: all * 2 }, (_, k) => make(k >> 1, k % 2 ? 1 : -1));
    for (const [name, size] of [["position", 3], ["along", 3], ["show", 1], ["wide", 1]] as const) g.setAttribute(name, new Float32BufferAttribute(new Float32Array(all * 2 * size), size));
    g.setAttribute("age", new Float32BufferAttribute(twice((n) => (n % LINKS) / (LINKS - 1)), 1));
    g.setAttribute("side", new Float32BufferAttribute(twice((_, side) => side), 1));
    g.setIndex(Array.from({ length: all }, (_, n) => ((n + 1) % LINKS ? [2 * n, 2 * n + 1, 2 * n + 2, 2 * n + 1, 2 * n + 3, 2 * n + 2] : [])).flat());
    return g;
  }, []);
  const smoke = useMaterial(() => ({
    uniforms: { a: { value: T.text }, b: { value: T.rose }, uDim: { value: 1 } },
    vertexShader: /* glsl */ `attribute vec3 along; attribute float age, side, show, wide; varying float vA, vS, vSide;
      void main() { vA = age; vS = show; vSide = side; vec4 v = modelViewMatrix * vec4(position, 1.0); v.xyz += normalize(cross(v.xyz, mat3(modelViewMatrix) * along) + 1e-6) * side * wide * (0.3 - 0.2 * age); gl_Position = projectionMatrix * v; }`,
    fragmentShader: /* glsl */ `uniform vec3 a, b; uniform float uDim; varying float vA, vS, vSide; void main() { gl_FragColor = vec4(mix(a, b, smoothstep(0.0, 0.25, vA)), 0.5 * pow(1.0 - vA, 1.6) * smoothstep(1.0, 0.1, abs(vSide)) * vS * uDim); }`,
    transparent: true, depthWrite: false, side: DoubleSide,
  }));
  useFrame(({ camera }) => {
    mesh.current!.visible = hangar.some(Boolean);
    if (!mesh.current!.visible) return;
    const { position, along, show, wide } = shape.attributes;
    // Each ribbon is where its ship was a moment ago, so it needs no memory.
    hangar.forEach((trip, i) => {
      const big = trip ? sizeOf(camera, ships[i].pos) : 0;
      for (let n = 0; n < LINKS; n++) {
        const k = 2 * (i * LINKS + n), then = trip ? clock.now - trip.t - (n / (LINKS - 1)) * GalaxyMotion.LINGER : -1;
        if (!trip || then < 0 || then > trip.end) { show.setX(k, 0); show.setX(k + 1, 0); if (!trip) continue; }
        const c = shipAt(trip, trip.t + then);
        for (const at of [k, k + 1]) {
          position.setXYZ(at, c.at[0] - c.to[0] * big, c.at[1] - c.to[1] * big, c.at[2] - c.to[2] * big); along.setXYZ(at, ...c.to); wide.setX(at, big);
          if (then >= 0 && then <= trip.end) show.setX(at, seenAt(trip, then) * (0.35 + 0.65 * c.gas));
        }
      }
    });
    position.needsUpdate = along.needsUpdate = show.needsUpdate = wide.needsUpdate = true;
    smoke.uniforms.uDim.value = alert ? 0.5 : 1;
  });
  return <mesh ref={mesh} visible={false} geometry={shape} material={smoke} frustumCulled={false} raycast={none} />;
}

/** One of the ships that fly: see fleet.ts. It is always in the scene, so that the first trip does not have to wait for the graphics
 *  card, but nothing of it is drawn, nor worked out, while it is on the ground. */
function Flying({ i }: { i: number }) {
  const T = theme(), ship = useRef<Group>(null), flame = useRef<Mesh>(null), s = ships[i];
  const alert = useStore((st) => st.alert);
  const fire = useMaterial(() => ({
    uniforms: { a: { value: T.text }, b: { value: T.rose }, uShow: { value: 0 } },
    vertexShader: /* glsl */ `varying float vY; varying vec3 vN, vV; void main() { vY = uv.y; vec4 v = modelViewMatrix * vec4(position, 1.0); vN = normalMatrix * normal; vV = -v.xyz; gl_Position = projectionMatrix * v; }`,
    fragmentShader: /* glsl */ `uniform vec3 a, b; uniform float uShow; varying float vY; varying vec3 vN, vV; void main() { float f = abs(dot(normalize(vN), normalize(vV))); gl_FragColor = vec4(mix(a, b, smoothstep(0.0, 0.55, vY)), (1.0 - vY) * f * uShow); }`,
    transparent: true, depthWrite: false,
  }));
  const cone = shared("flame", () => new ConeGeometry(0.19, 1, 20, 1, true).translate(0, 0.5, 0).rotateX(-Math.PI / 2));
  useFrame(({ camera }) => {
    const trip = hangar[i], g = ship.current!;
    g.visible = !!trip && s.show > 0.01;
    if (!trip) return;
    const t = clock.now - trip.t;
    g.position.copy(s.pos);
    g.quaternion.setFromUnitVectors(nose, ahead.copy(s.to)).multiply(lean.setFromAxisAngle(nose, -s.turn * 0.7));
    // The one that brings the first report stays: it ends just like the ship that waits there.
    const stays = trip.home && dock.coming ? GalaxyMotion.smooth(GalaxyMotion.clamp((t - trip.end + 0.8) / 0.8)) : 0;
    if (stays) g.quaternion.slerp(docked, stays);
    g.scale.setScalar(GalaxyMotion.mix(sizeOf(camera, s.pos), SIZE, stays) * Math.max(0.001, s.show));
    fire.uniforms.uShow.value = 0.95 * (1 - stays) * (alert ? 0.5 : 1);
    flame.current!.scale.set(1, 1, (0.5 + 1.6 * s.gas) * (1 + 0.09 * Math.sin(t * 47) + 0.06 * Math.sin(t * 83)));
  });
  return (
    <group ref={ship} visible={false} userData={{ ship: "flying" }}>
      <Craft model={MODELS[i % MODELS.length]} dim={alert ? 0.5 : 1} />
      <mesh ref={flame} geometry={cone} material={fire} position={[0, 0, MODELS[i % MODELS.length] === "steel" ? -1.4 : -0.95]} raycast={none} />
    </group>
  );
}

/** Beside the star, in a green ring: there is a report for Central to review. While the first one is on its way there is nobody. */
function Docked() {
  const T = theme(), b = body(DOCK)!, ring = useRef<Mesh>(null), group = useRef<Group>(null), crafts = useRef<Group>(null);
  const alert = useStore((s) => s.alert);
  const mat = useMaterial(() => ({
    uniforms: { uColor: { value: T.green }, uShow: { value: 0 } },
    vertexShader: /* glsl */ `varying vec2 vP; void main() { vP = position.xy * 1.1; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
    fragmentShader: /* glsl */ `uniform vec3 uColor; uniform float uShow; varying vec2 vP; void main() { float e = fwidth(vP.x), d = abs(length(vP) - 1.0), w = max(min(0.03, e * 1.5), e); gl_FragColor = vec4(uColor, smoothstep(w + e, w, d) * uShow); }`,
    transparent: true, depthWrite: false,
  }));
  useFrame(({ camera }, dt) => {
    ring.current!.quaternion.copy(camera.quaternion);
    mat.uniforms.uShow.value = dock.coming ? 0 : reducedMotion.matches ? 1 : ease(mat.uniforms.uShow.value, alert ? 0.45 : 1, 4, dt);
    group.current!.visible = !dock.coming && get().place.kind !== "moon";
    crafts.current!.children.forEach((c, i) => { c.visible = i === dock.model; }); // the one that brought the last report
  });
  return (
    <group ref={group} position={b.pos} userData={{ ship: "docked" }}>
      <group ref={crafts} rotation={AT_DOCK} scale={SIZE}>{MODELS.map((m) => <group key={m}><Craft model={m} dim={alert ? 0.5 : 1} /></group>)}</group>
      <mesh ref={ring} geometry={quad()} material={mat} scale={b.r * 1.1} raycast={none} />
      <mesh geometry={smallBall()} scale={b.r} visible={false} onClick={(e) => tapped(e) && page().jump("review")} onPointerOver={() => { live.hover = DOCK; }} onPointerOut={() => { if (live.hover === DOCK) live.hover = null; }} />
    </group>
  );
}

/** Parked under a planet, only while somebody needs you there. */
function Parked({ project }: { project: string }) {
  const g = useRef<Group>(null), b = planetBody(project), size = useRef(0);
  const here = useStore((s) => s.hot.has(project));
  useFrame((_, dt) => {
    size.current = reducedMotion.matches ? (here ? 1 : 0) : ease(size.current, here ? 1 : 0, 3.5, dt);
    g.current!.visible = size.current > 0.01;
    g.current!.scale.setScalar(Math.max(0.001, size.current * 0.66));
    g.current!.position.set(b.pos.x, b.pos.y - b.r - 1.4 - (1 - size.current) * 5, b.pos.z);
  });
  return <group ref={g as Ref<Group>} userData={{ ship: "parked" }} rotation={[-Math.PI / 2, 0, 0.5]}><Craft model="steel" dim={0.75} /></group>;
}

/** The ships that fly for something that happened, and the ones that wait: one beside the star and one under each planet that needs you. */
export default function Ships() {
  const planets = useStore((s) => s.plan.planets), reports = useStore((s) => s.scene.workers.some((w) => w.state === "review"));
  return (
    <>
      {hangar.map((_, i) => <Flying key={i} i={i} />)}
      <Trails />
      {reports && <Docked />}
      {planets.map((p) => <Parked key={p.id} project={p.id} />)}
    </>
  );
}
