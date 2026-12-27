import { useFrame } from "@react-three/fiber";
import { useRef, type Ref } from "react";
import { ExtrudeGeometry, Group, LatheGeometry, Mesh, Shape, Vector2 } from "three";
import { live } from "../live";
import { reducedMotion } from "../env";
import { get, page, useStore } from "../store";
import { theme } from "../theme";
import { ease, partParams, quad, shared, smallBall, useMaterial } from "./kit";
import { body, DOCK, planetBody } from "./world";
import { tapped } from "./pointer";

type Model = "rocket" | "steel";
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

/** Beside the star, in a green ring: there is a report for Central to review. */
function Docked() {
  const T = theme(), b = body(DOCK)!, ring = useRef<Mesh>(null), group = useRef<Group>(null);
  const alert = useStore((s) => s.alert);
  const mat = useMaterial(() => ({
    uniforms: { uColor: { value: T.green }, uShow: { value: 1 } },
    vertexShader: /* glsl */ `varying vec2 vP; void main() { vP = position.xy * 1.1; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
    fragmentShader: /* glsl */ `uniform vec3 uColor; uniform float uShow; varying vec2 vP; void main() { float e = fwidth(vP.x), d = abs(length(vP) - 1.0), w = max(min(0.03, e * 1.5), e); gl_FragColor = vec4(uColor, smoothstep(w + e, w, d) * uShow); }`,
    transparent: true, depthWrite: false,
  }));
  useFrame(({ camera }, dt) => {
    ring.current!.quaternion.copy(camera.quaternion);
    mat.uniforms.uShow.value = ease(mat.uniforms.uShow.value, alert ? 0.45 : 1, 4, dt);
    group.current!.visible = get().place.kind !== "moon";
  });
  return (
    <group ref={group} position={b.pos} userData={{ ship: "docked" }}>
      <group rotation={[-Math.PI / 2 + 0.25, 0.35, 0]} scale={0.92}><Craft model="rocket" dim={alert ? 0.5 : 1} /></group>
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

/** The ships that wait: one beside the star and one under each planet that needs you. None flies on its own. */
export default function Ships() {
  const planets = useStore((s) => s.plan.planets), reports = useStore((s) => s.scene.workers.some((w) => w.state === "review"));
  return (
    <>
      {reports && <Docked />}
      {planets.map((p) => <Parked key={p.id} project={p.id} />)}
    </>
  );
}
