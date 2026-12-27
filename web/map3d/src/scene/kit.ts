import { useEffect, useMemo } from "react";
import {
  BufferGeometry, Color, DoubleSide, Float32BufferAttribute, Quaternion, ShaderMaterial, SphereGeometry, PlaneGeometry, Vector3, Vector4,
  type ShaderMaterialParameters,
} from "three";
import { theme } from "../theme";
import { lite } from "../env";
import { NOISE } from "./glsl";

/* Small pieces that several bodies share. */

export const OCTAVES = () => ({ OCTAVES: lite() ? 3 : 5 });

export const useMaterial = (make: () => ShaderMaterialParameters) => {
  const material = useMemo(() => new ShaderMaterial(make()), []); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => () => material.dispose(), [material]);
  return material;
};

/** Moves a number towards another at the same pace on any screen. */
export const ease = (from: number, to: number, speed: number, dt: number) => from + (to - from) * (1 - Math.exp(-speed * dt));

/** A shape of one component: it leaves the graphics card with it. The map stays open for days, and moons come and go. */
export const useShape = <T extends BufferGeometry | null>(make: () => T, deps: unknown[]) => {
  const shape = useMemo(make, deps); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => () => shape?.dispose(), [shape]);
  return shape;
};

const geometries = new Map<string, BufferGeometry>();
const once = <T extends BufferGeometry>(key: string, make: () => T) => {
  if (!geometries.has(key)) geometries.set(key, make());
  return geometries.get(key) as T;
};
/** Shapes that everybody shares belong to one canvas: the next one makes its own. */
export const clearShapes = () => { geometries.forEach((g) => g.dispose()); geometries.clear(); };
/** Any other shape that several bodies share. */
export const shared = <T extends BufferGeometry>(key: string, make: () => T) => once(key, make);
export const ball = () => once("ball", () => new SphereGeometry(1, lite() ? 64 : 112, lite() ? 40 : 72));
export const smallBall = () => once("small", () => new SphereGeometry(1, 40, 28));
export const quad = () => once("quad", () => new PlaneGeometry(2, 2));

/* ── Glow: only Central and who needs you may use it ────────────────── */
export const glowParams = (color: Color): ShaderMaterialParameters => ({
  uniforms: { uColor: { value: color }, uAlpha: { value: theme().glow }, uShow: { value: 1 } },
  vertexShader: /* glsl */ `varying vec2 vP; void main() { vP = position.xy; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
  // The same curve as .glow in the current map: full at the center, half at 35 %, nothing at the edge.
  fragmentShader: /* glsl */ `
    uniform vec3 uColor; uniform float uAlpha, uShow; varying vec2 vP;
    #define OCTAVES 1
    ${NOISE}
    void main() {
      float r = length(vP);
      float a = r < 0.35 ? mix(1.0, 0.5, r / 0.35) : 0.5 * pow(max(0.0, 1.0 - (r - 0.35) / 0.65), 1.5);
      a = a * uAlpha * uShow + (hash1(vec3(gl_FragCoord.xy, 7.0)) - 0.5) / 160.0 * step(r, 0.98);
      gl_FragColor = vec4(uColor, max(0.0, a));
    }`,
  transparent: true, depthWrite: false,
});

/* ── Lines of the orbits: always the same width on the screen ───────── */
export const orbitGeometry = () => once("orbit", () => {
  const n = 720, at: number[] = [], side: number[] = [], index: number[] = [];
  for (let i = 0; i <= n; i++) {
    at.push(i / n, 0, 0, i / n, 0, 0); side.push(-1, 1);
    if (i < n) index.push(2 * i, 2 * i + 1, 2 * i + 2, 2 * i + 1, 2 * i + 3, 2 * i + 2);
  }
  const g = new BufferGeometry();
  g.setAttribute("position", new Float32BufferAttribute(at, 3));
  g.setAttribute("side", new Float32BufferAttribute(side, 1));
  g.setIndex(index);
  return g;
});
/** holes: how many bodies may stand on this line. */
export const orbitParams = (color: Color, dash: number, alpha: number, width: number, holes: number): ShaderMaterialParameters => ({
  defines: { HOLES: holes },
  uniforms: {
    uAxes: { value: new Vector3(1, 1, 0) }, uColor: { value: color }, uAlpha: { value: alpha }, uRing: { value: 1 }, uPixel: { value: 1 },
    uWidth: { value: width }, uDash: { value: dash }, uFar: { value: new Vector3(0, 1, 1) },
    uHoles: { value: Array.from({ length: holes }, () => new Vector4()) },
  },
  vertexShader: /* glsl */ `
    attribute float side; uniform vec3 uAxes; uniform float uPixel, uWidth; varying float vSide, vAt, vDepth; varying vec3 vW;
    void main() {
      float a = position.x * 6.28318530718;
      vec4 o = vec4(cos(a) * uAxes.x, 0.0, sin(a) * uAxes.y, 1.0), p = modelViewMatrix * o;
      vW = (modelMatrix * o).xyz;
      vec3 along = mat3(modelViewMatrix) * vec3(-sin(a) * uAxes.x, 0.0, cos(a) * uAxes.y);
      vec3 out3 = normalize(cross(normalize(p.xyz), along) + 1e-6);
      p.xyz += out3 * side * (uWidth * 0.5 + 1.0) * uPixel * max(0.05, -p.z);
      vSide = side * (uWidth * 0.5 + 1.0); vAt = position.x; vDepth = -p.z;
      gl_Position = projectionMatrix * p;
    }`,
  fragmentShader: /* glsl */ `
    uniform vec3 uColor, uFar; uniform vec4 uHoles[HOLES]; uniform float uAlpha, uRing, uDash, uWidth; varying float vSide, vAt, vDepth; varying vec3 vW;
    void main() {
      float a = smoothstep(uWidth * 0.5 + 0.6, uWidth * 0.5 - 0.4, abs(vSide));
      if (uDash > 0.0) { float d = abs(fract(vAt * uDash) - 0.5), e = fwidth(vAt * uDash); a *= smoothstep(0.14 + e, 0.14 - e, d); }
      // The far side of an orbit fades a little; what is right next to the camera fades out.
      a *= mix(uFar.z, uFar.y, smoothstep(0.62, 1.5, vDepth / max(uFar.x, 1.0))) * smoothstep(1.0, 6.0, vDepth);
      // The line opens where a body stands on it, instead of running it through.
      for (int i = 0; i < HOLES; i++) if (uHoles[i].w > 0.0) a *= smoothstep(1.15, 2.3, length(vW - uHoles[i].xyz) / uHoles[i].w);
      gl_FragColor = vec4(uColor, a * uAlpha * uRing);
    }`,
  transparent: true, depthWrite: false, side: DoubleSide,
});

/* ── The trail of whoever is working: a tail that follows the curve of the orbit ── */
export const trailGeometry = (R: number, r: number) => {
  const span = Math.min(1.5, (r * 5.2) / R), n = 40, m = 18;
  const pos: number[] = [], normal: number[] = [], along: number[] = [], index: number[] = [];
  for (let i = 0; i <= n; i++) {
    const q = i / n, a = -q * span, w = r * 0.8 * (1 - q) ** 0.9;
    for (let j = 0; j <= m; j++) {
      const b = (j / m) * Math.PI * 2, out = Math.cos(b), up = Math.sin(b);
      const nx = Math.cos(a) * out, nz = Math.sin(a) * out;
      pos.push(Math.cos(a) * R + nx * w, up * w, Math.sin(a) * R + nz * w);
      normal.push(nx, up, nz); along.push(q);
      if (i < n && j < m) { const k = i * (m + 1) + j; index.push(k, k + 1, k + m + 1, k + 1, k + m + 2, k + m + 1); }
    }
  }
  const g = new BufferGeometry();
  g.setAttribute("position", new Float32BufferAttribute(pos, 3));
  g.setAttribute("normal", new Float32BufferAttribute(normal, 3));
  g.setAttribute("along", new Float32BufferAttribute(along, 1));
  g.setIndex(index);
  return g;
};
export const trailParams = (color: Color): ShaderMaterialParameters => ({
  uniforms: { uColor: { value: color }, uShow: { value: 1 } },
  vertexShader: /* glsl */ `attribute float along; varying float vA; varying vec3 vN, vV;
    void main() { vA = along; vec4 v = modelViewMatrix * vec4(position, 1.0); vV = -v.xyz; vN = normalMatrix * normal; gl_Position = projectionMatrix * v; }`,
  fragmentShader: /* glsl */ `uniform vec3 uColor; uniform float uShow; varying float vA; varying vec3 vN, vV;
    void main() { float f = abs(dot(normalize(vN), normalize(vV))); gl_FragColor = vec4(uColor, 0.4 * pow(1.0 - vA, 1.7) * f * f * uShow); }`,
  transparent: true, depthWrite: false,
});

/* ── Flat painted parts: probe and ships ────────────────────────────── */
export const partParams = (color: Color, floor = 0.62): ShaderMaterialParameters => ({
  uniforms: { uColor: { value: color }, uBase: { value: theme().base }, uDim: { value: 1 }, uFloor: { value: floor } },
  vertexShader: /* glsl */ `varying vec3 vN, vP; void main() { vec4 w = modelMatrix * vec4(position, 1.0); vP = w.xyz; vN = mat3(modelMatrix) * normal; gl_Position = projectionMatrix * viewMatrix * w; }`,
  fragmentShader: /* glsl */ `uniform vec3 uColor, uBase; uniform float uDim, uFloor; varying vec3 vN, vP;
    void main() {
      vec3 n = normalize(vN) * (gl_FrontFacing ? 1.0 : -1.0), sun = normalize(vec3(0.0, 14.0, 0.0) - vP), eye = normalize(cameraPosition - vP);
      float l = max(0.0, dot(n, sun)) * 0.75 + max(0.0, dot(n, eye)) * 0.45;
      gl_FragColor = vec4(mix(uBase, uColor * mix(uFloor, 1.0, min(1.0, l)), uDim), 1.0);
    }`,
  side: DoubleSide,
});

export const Y = new Vector3(0, 1, 0);
export const turnY = (angle: number, out = new Quaternion()) => out.setFromAxisAngle(Y, angle);
