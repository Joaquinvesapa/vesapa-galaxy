import { useFrame } from "@react-three/fiber";
import { memo, useMemo, useRef } from "react";
import { BufferGeometry, DoubleSide, Float32BufferAttribute, Matrix3, Matrix4, Mesh, Quaternion, RingGeometry, Vector3 } from "three";
import { projectAt } from "../journey";
import { live } from "../live";
import { get, goProject } from "../store";
import { paletteOf, theme } from "../theme";
import type { PlanetName } from "../types";
import { lite } from "../env";
import { ball, ease, OCTAVES, turnY, useMaterial, useShape } from "./kit";
import { BODY_VERTEX, PLANET_FRAGMENT, RING_FRAGMENT } from "./glsl";
import { blocks, goalOf, lightFrom, planetBody, sky } from "./world";
import { tapped } from "./pointer";

const KINDS: (PlanetName | "")[] = ["Saturno", "Júpiter", "Neptuno", "Urano", "Tierra", "Marte", "Venus", "Mercurio", ""];
const RINGS: Partial<Record<PlanetName | "", [number, number]>> = { Saturno: [1.34, 1.97], Urano: [1.44, 1.66] };
const spin = new Quaternion(), m4 = new Matrix4();

/** Points of ice that go around with the rings, faster the closer they are. */
function Grains({ of, thin }: { of: string; thin: boolean }) {
  const T = theme(), points = useRef<Mesh>(null);
  const geometry = useShape(() => {
    const n = thin ? 90 : lite() ? 420 : 900, seed: number[] = [], zero: number[] = [];
    let s = 7;
    const rnd = () => ((s = (s * 16807) % 2147483647) / 2147483647);
    const lanes = thin ? [[1.575, 0.05]] : [[1.38, 0.08], [1.525, 0.19], [1.525, 0.19], [1.83, 0.1]];
    for (let i = 0; i < n; i++) {
      const [from, wide] = lanes[i % lanes.length];
      seed.push(from + rnd() * wide, rnd() * Math.PI * 2, rnd());
      zero.push(0, 0, 0);
    }
    const g = new BufferGeometry();
    g.setAttribute("position", new Float32BufferAttribute(zero, 3));
    g.setAttribute("seed", new Float32BufferAttribute(seed, 3));
    return g;
  }, [thin]);
  const material = useMaterial(() => ({
    uniforms: { uColor: { value: T.text }, uBase: { value: T.base }, uTime: { value: 0 }, uShow: { value: 1 }, uPixel: { value: 1 } },
    vertexShader: /* glsl */ `attribute vec3 seed; uniform float uTime, uPixel; varying float vA;
      void main() { float a = seed.y - uTime * 0.11 / pow(seed.x, 1.5); vec4 v = modelViewMatrix * vec4(cos(a) * seed.x, (seed.z - 0.5) * 0.012, sin(a) * seed.x, 1.0);
        vA = 0.15 + 0.5 * seed.z * seed.z; gl_PointSize = clamp((0.6 + 0.8 * seed.z) * uPixel, 1.0, 2.6); gl_Position = projectionMatrix * v; }`,
    fragmentShader: /* glsl */ `uniform vec3 uColor; uniform float uShow; varying float vA; void main() { if (length(gl_PointCoord - 0.5) > 0.5) discard; gl_FragColor = vec4(uColor, vA * uShow); }`,
    transparent: true, depthWrite: false,
  }));
  useFrame(({ gl }) => {
    material.uniforms.uTime.value = sky.time;
    const px = live.px.get(of) ?? 0;
    material.uniforms.uPixel.value = gl.getPixelRatio() * Math.min(1.6, px / 90);
    material.uniforms.uShow.value = Math.min(1, px / 60) * (get().alert ? 0.45 : 1);
  });
  return <points ref={points as never} geometry={geometry} material={material} frustumCulled={false} raycast={() => null} renderOrder={2} />;
}

const Planet = memo(function Planet({ id, name, busy }: { id: string; name: PlanetName | ""; busy: boolean }) {
  const T = theme(), b = planetBody(id), mesh = useRef<Mesh>(null), group = useRef<Mesh>(null);
  const ring = RINGS[name], tilt = b.tilt;
  const shared = useMemo(() => {
    const [p1, p2, p3, p4] = paletteOf(name);
    return {
      p1: { value: p1 }, p2: { value: p2 }, p3: { value: p3 }, p4: { value: p4 },
      uBase: { value: T.base }, uText: { value: T.text }, uGold: { value: T.gold },
      uSun: { value: new Vector3() }, uCenter: { value: b.pos }, uRing: { value: new Vector3(0, 1, 0).applyQuaternion(tilt) },
      uAxes: { value: new Matrix3() }, uRadius: { value: b.r }, uTime: { value: 0 }, uDetail: { value: 0 }, uDim: { value: 1 }, uFade: { value: 1 },
    };
  }, [T, b, name, tilt]);
  const skin = useMaterial(() => ({
    defines: { ...OCTAVES(), KIND: KINDS.indexOf(name), ...(name === "Saturno" ? { RINGS: 1 } : {}) },
    uniforms: shared, vertexShader: BODY_VERTEX, fragmentShader: PLANET_FRAGMENT,
  }));
  const disc = useMaterial(() => ({
    defines: { OCTAVES: 1, ...(name === "Urano" ? { THIN: 1 } : {}) },
    uniforms: shared, vertexShader: BODY_VERTEX, fragmentShader: RING_FRAGMENT, transparent: true, side: DoubleSide, depthWrite: false,
  }));
  const ringShape = useShape(() => (ring ? new RingGeometry(ring[0], ring[1], lite() ? 120 : 220, 1).rotateX(-Math.PI / 2) : null), [ring]);

  useFrame(({ camera }, dt) => {
    const g = group.current!, { alert, hot, place, arrived } = get();
    g.position.copy(b.pos);
    g.scale.setScalar(b.r);
    mesh.current!.quaternion.copy(tilt).multiply(turnY(b.spin * Math.PI * 2, spin));
    lightFrom(b.pos, shared.uSun.value);
    shared.uAxes.value.setFromMatrix4(m4.makeRotationFromQuaternion(mesh.current!.quaternion));
    shared.uRadius.value = b.r;
    shared.uTime.value = sky.time * (busy ? 1 : 0.25);
    // One that stands between the camera and what you came to see lets you see through it.
    const goal = goalOf(place);
    shared.uFade.value = ease(shared.uFade.value, goal && goal !== b && arrived && blocks(b, camera.position, goal, 1.6) ? 0 : 1, 6, dt);
    live.fade.set(b.key, shared.uFade.value);
    g.visible = shared.uFade.value > 0.02;
    const px = live.px.get(b.key) ?? 0;
    shared.uDetail.value = Math.min(1, Math.max(0, (px - 14) / 90));
    // Quiet projects step back, and in an alert everything does, except where somebody needs you.
    const here = projectAt(place) === id, needed = hot.has(id);
    const dim = here ? (alert && !needed ? 0.62 : 1) : alert ? (needed ? 0.8 : busy ? 0.42 : 0.34) : busy ? 1 : 0.8;
    // One without a name of its own is a plain rock, and never as bright as the eight.
    shared.uDim.value = ease(shared.uDim.value, dim * (name ? 1 : 0.75), 4, dt);
  });

  return (
    <group ref={group as never}>
      <mesh
        ref={mesh}
        geometry={ball()}
        material={skin}
        userData={{ planet: true }}
        onClick={(e) => shared.uFade.value > 0.5 && tapped(e) && goProject(id)}
        onPointerOver={(e) => { e.stopPropagation(); live.hover = b.key; }}
        onPointerOut={() => { if (live.hover === b.key) live.hover = null; }}
      />
      {/* A larger target than the drawing: small planets are hard to hit. */}
      {!busy && (
        <mesh geometry={ball()} scale={1.9} onClick={(e) => shared.uFade.value > 0.5 && tapped(e) && goProject(id)} visible={false} />
      )}
      {ring && ringShape && (
        <group quaternion={tilt}>
          <mesh geometry={ringShape} material={disc} renderOrder={1} raycast={() => null} />
          <Grains of={b.key} thin={name === "Urano"} />
        </group>
      )}
    </group>
  );
});
export default Planet;
