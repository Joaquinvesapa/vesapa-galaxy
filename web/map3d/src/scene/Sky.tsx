import { useFrame, useThree } from "@react-three/fiber";
import { useEffect, useMemo, useRef } from "react";
import { BackSide, BufferGeometry, CubeCamera, Float32BufferAttribute, HalfFloatType, Mesh, Scene, ShaderMaterial, Shape, ShapeGeometry, Vector3, WebGLCubeRenderTarget, type WebGLRenderer } from "three";
import { lite } from "../env";
import { clock, goOf, riseOf, shipAt, starLit } from "../fleet";
import { projectAt } from "../journey";
import type { Vec } from "../place";
import { get, useStore } from "../store";
import { theme } from "../theme";
import { ball, ease, orbitGeometry, orbitParams, useMaterial, useShape } from "./kit";
import { NOISE } from "./glsl";
import { bow, orbitAxes, orbitPlanes, planetBody } from "./world";

const random = (seed: number) => () => ((seed = (seed * 16807) % 2147483647) / 2147483647);

/** Stars at very different distances: when the camera travels, the near ones pass and the far ones stay. */
function Stars() {
  const T = theme();
  const geometry = useShape(() => {
    const rnd = random(77), pos: number[] = [], look: number[] = [], k = lite() ? 0.5 : 1;
    const layer = (n: number, from: number, to: number, flatness: number, size: number, alpha: number) => {
      for (let i = 0; i < n * k; i++) {
        const a = rnd() * Math.PI * 2, y = (rnd() * 2 - 1) * flatness, r = from + (to - from) * Math.cbrt(rnd()), c = Math.sqrt(1 - y * y);
        pos.push(Math.cos(a) * c * r, y * r, Math.sin(a) * c * r);
        look.push(size * (0.7 + 0.9 * rnd() ** 6), alpha * (0.25 + 0.75 * rnd() ** 2.4));
      }
    };
    layer(2600, 700, 900, 1, 1.25, 0.75);
    layer(700, 260, 520, 1, 1.3, 0.6);
    layer(420, 30, 190, 0.35, 1.1, 0.34); // dust inside the system: it gives the sense of speed
    const g = new BufferGeometry();
    g.setAttribute("position", new Float32BufferAttribute(pos, 3));
    g.setAttribute("look", new Float32BufferAttribute(look, 2));
    return g;
  }, []);
  const mat = useMaterial(() => ({
    uniforms: { uColor: { value: T.subtle }, uText: { value: T.text }, uRatio: { value: 1 }, uDim: { value: 1 } },
    vertexShader: /* glsl */ `attribute vec2 look; uniform float uRatio; varying float vA, vS; void main() { vec4 v = modelViewMatrix * vec4(position, 1.0); vA = look.y * smoothstep(2.0, 12.0, -v.z); vS = look.x; gl_PointSize = max(1.0, look.x * uRatio); gl_Position = projectionMatrix * v; }`,
    fragmentShader: /* glsl */ `uniform vec3 uColor, uText; uniform float uDim; varying float vA, vS; void main() { gl_FragColor = vec4(mix(uColor, uText, step(1.7, vS)), vA * uDim * smoothstep(0.5, 0.3, length(gl_PointCoord - 0.5))); }`,
    transparent: true, depthWrite: false,
  }));
  useFrame(({ gl }, dt) => {
    mat.uniforms.uRatio.value = gl.getPixelRatio() * 1.15;
    mat.uniforms.uDim.value = ease(mat.uniforms.uDim.value, get().alert ? 0.55 : 1, 4, dt);
  });
  return <points geometry={geometry} material={mat} frustumCulled={false} raycast={() => null} renderOrder={-9} />;
}

const DOME = /* glsl */ `varying vec3 vD; void main() { vD = position; vec4 v = viewMatrix * vec4(cameraPosition + position * 950.0, 1.0); gl_Position = projectionMatrix * v; }`;

/** The clouds never change, so their noise is painted only once, on the six faces of a cube. */
const paintClouds = (gl: WebGLRenderer) => {
  const T = theme(), target = new WebGLCubeRenderTarget(lite() ? 256 : 512, { type: HalfFloatType });
  const paint = new ShaderMaterial({
    defines: { OCTAVES: lite() ? 3 : 4 },
    uniforms: { uBase: { value: T.base }, uSurface: { value: T.surface }, uOverlay: { value: T.overlay } },
    vertexShader: DOME,
    fragmentShader: /* glsl */ `uniform vec3 uBase, uSurface, uOverlay; varying vec3 vD;
      ${NOISE}
      void main() {
        vec3 d = normalize(vD); float lane = dot(d, normalize(vec3(0.35, 0.86, -0.38)));
        float w = fbm(d * 2.4 + 4.0), band = exp(-pow((lane + 0.16 * w) / 0.24, 2.0));
        float dust = smoothstep(-0.1, 0.5, fbm(d * 5.0 + w)), k = band * (0.35 + 0.65 * smoothstep(-0.35, 0.4, w)) * (1.0 - 0.6 * dust);
        gl_FragColor = vec4(mix(mix(uBase, uSurface, min(1.0, k * 0.9)), uOverlay, k * k * 0.14), 1.0);
      }`,
    side: BackSide, depthWrite: false, depthTest: false,
  });
  const room = new Scene(), dome = new Mesh(ball(), paint);
  dome.frustumCulled = false;
  room.add(dome);
  new CubeCamera(0.1, 2000, target).update(gl, room);
  paint.dispose();
  return target;
};

/** The farthest layer: clouds barely lighter than the background, in the tones of the surfaces of the theme. */
function Clouds() {
  const gl = useThree((s) => s.gl);
  const sky = useMemo(() => paintClouds(gl), [gl]);
  useEffect(() => () => sky.dispose(), [sky]);
  const mat = useMaterial(() => ({
    defines: { OCTAVES: 1 },
    uniforms: { uSky: { value: sky.texture } },
    vertexShader: DOME,
    fragmentShader: /* glsl */ `uniform samplerCube uSky; varying vec3 vD;
      ${NOISE}
      void main() { gl_FragColor = vec4(dither(textureCube(uSky, vD).rgb), 1.0); }`,
    side: BackSide, depthWrite: false, depthTest: false,
  }));
  return <mesh geometry={ball()} material={mat} frustumCulled={false} raycast={() => null} renderOrder={-10} />;
}

/** Bodies that may stand on one orbit. The line runs through any other. */
const HOLES = 12;
/** The four orbits. A whole line is now; the dotted ones are the past. */
function Orbit({ band }: { band: number }) {
  const T = theme(), mesh = useRef<Mesh>(null);
  const mat = useMaterial(() => orbitParams(T.muted, 0, 0.6, 1.25, HOLES));
  useFrame(({ camera, size }, dt) => {
    const [a, b] = orbitAxes()[band], u = mat.uniforms, { alert, place, plan } = get(), at = projectAt(place), on = plan.planets.filter((p) => p.band === band);
    u.uAxes.value.set(a, b, 0);
    // A dot every few units, whatever the length of the orbit is.
    u.uDash.value = band ? Math.round((Math.PI * (a + b)) / 0.95) : 0;
    for (let i = 0; i < HOLES; i++) { const o = on[i] && planetBody(on[i].id); if (o) u.uHoles.value[i].set(o.pos.x, o.pos.y, o.pos.z, o.r); else u.uHoles.value[i].w = 0; }
    u.uPixel.value = (2 * Math.tan(((camera as never as { fov: number }).fov * Math.PI) / 360)) / size.height;
    u.uFar.value.set(camera.position.length(), 0.5, 1.15);
    const here = at !== null && on.some((p) => p.id === at);
    u.uAlpha.value = ease(u.uAlpha.value, (band ? 0.62 : 0.5) * (alert ? 0.6 : 1) * (here || at === null ? 1 : 0.55), 4, dt);
  });
  return <mesh ref={mesh} quaternion={orbitPlanes[band]} geometry={orbitGeometry()} material={mat} frustumCulled={false} raycast={() => null} renderOrder={-3} />;
}

/** Seconds that a star takes to its place, on its own or from the ship that brought it. */
const SOAR = 1.6, FROM_SHIP = 1;
const start = new Vector3();
/** How much of a star of today is seen, and where: the ones that have just been closed come from where their moon was. */
const arrive = (id: string, to: Vec, at: Vector3) => {
  const go = goOf(id) as { at: number; star?: boolean; from?: Vector3 } | undefined, rise = riseOf(id), { now } = clock;
  at.set(...to);
  if (go?.star) { if (!go.from) return 0; bow(go.from, to, (now - go.at) / SOAR, at); return Math.min(1, ((now - go.at) / SOAR) * 2.2); }
  if (!rise?.trip) return starLit(id);
  if (now < rise.at) return 0;
  bow(start.set(...shipAt(rise.trip, rise.at).at), to, (now - rise.at) / FROM_SHIP, at);
  return 1;
};

/** Tasks closed today: four-pointed, and a bit larger than any other star. Once in their place they stay still. */
function Closed() {
  const T = theme(), group = useRef<Mesh>(null), stars = useStore((s) => s.plan.stars);
  const shape = useShape(() => {
    const s = new Shape();
    for (let i = 0; i < 8; i++) { const r = i % 2 ? 0.24 : 1, a = (i * Math.PI) / 4; s[i ? "lineTo" : "moveTo"](r * Math.sin(a), r * Math.cos(a)); }
    return new ShapeGeometry(s);
  }, []);
  const mat = useMaterial(() => ({
    uniforms: { uColor: { value: T.text }, uShow: { value: 1 } },
    vertexShader: /* glsl */ `void main() { gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
    fragmentShader: /* glsl */ `uniform vec3 uColor; uniform float uShow; void main() { gl_FragColor = vec4(uColor, uShow); }`,
    transparent: true, depthWrite: false,
  }));
  const at = new Vector3();
  useFrame(({ camera }, dt) => {
    mat.uniforms.uShow.value = ease(mat.uniforms.uShow.value, get().alert ? 0.45 : 0.9, 4, dt);
    group.current!.children.forEach((m, i) => {
      const lit = arrive(stars[i].id, stars[i].at, m.position);
      m.visible = lit > 0.01;
      m.quaternion.copy(camera.quaternion);
      // They keep a readable size from far away, and never get in the way from close.
      m.scale.setScalar(Math.min(1.15, m.getWorldPosition(at).distanceTo(camera.position) * 0.0062) * Math.max(0.01, lit));
    });
  });
  return (
    <group ref={group as never}>
      {stars.map((s) => <mesh key={s.id} userData={{ star: s.id }} geometry={shape} material={mat} raycast={() => null} />)}
    </group>
  );
}

export default function Sky() {
  return (
    <>
      <Clouds />
      <Stars />
      {orbitPlanes.map((_, i) => <Orbit key={i} band={i} />)}
      <Closed />
    </>
  );
}
