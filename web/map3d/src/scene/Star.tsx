import { useFrame } from "@react-three/fiber";
import { useRef } from "react";
import { Mesh } from "three";
import { theme } from "../theme";
import { live } from "../live";
import { get, go } from "../store";
import { ball, ease, glowParams, OCTAVES, quad, useMaterial } from "./kit";
import { NOISE } from "./glsl";
import { body, sky, STAR } from "./world";
import { tapped } from "./pointer";

const lit = () => (get().scene.central.open === false ? 0 : 1);

/** Central: a living star. Granules that boil, and two ragged coronas that turn against each other. */
export default function Star() {
  const T = theme(), star = body(STAR)!;
  const crown = useRef<Mesh>(null), glow = useRef<Mesh>(null);
  const skin = useMaterial(() => ({
    defines: OCTAVES(),
    uniforms: { a: { value: T.sun[0] }, b: { value: T.sun[1] }, c: { value: T.sun[2] }, uBase: { value: T.base }, uTime: { value: 0 }, uDim: { value: 1 }, uText: { value: T.text }, uEmber: { value: T.overlay }, uRim: { value: T.muted }, uLit: { value: lit() } },
    vertexShader: /* glsl */ `varying vec3 vObj, vN, vV; void main() { vObj = position; vec4 v = modelViewMatrix * vec4(position, 1.0); vV = -v.xyz; vN = normalMatrix * normal; gl_Position = projectionMatrix * v; }`,
    fragmentShader: /* glsl */ `
      uniform vec3 a, b, c, uBase, uText, uEmber, uRim; uniform float uTime, uDim, uLit; varying vec3 vObj, vN, vV;
      ${NOISE}
      // Distance to the nearest and to the second cell: the dark lines between granules.
      vec2 cells(vec3 p) {
        vec3 i = floor(p), f = fract(p); vec2 d = vec2(8.0);
        for (int x = -1; x <= 1; x++) for (int y = -1; y <= 1; y++) for (int z = -1; z <= 1; z++) {
          vec3 g = vec3(x, y, z), h = hash3(i + g), o = g + 0.5 + 0.42 * sin(uTime * (0.35 + 0.4 * h) + 6.28 * h) - f; float k = dot(o, o);
          if (k < d.x) d = vec2(k, d.x); else if (k < d.y) d.y = k;
        }
        return sqrt(d);
      }
      void main() {
        vec3 p = vObj + 0.09 * vec3(fbm(vObj * 3.0 + uTime * 0.05), fbm(vObj * 3.0 + 9.0), fbm(vObj * 3.0 - uTime * 0.04));
        vec2 g = cells(p * 10.5);
        float vein = 0.45 + 0.55 * smoothstep(0.0, 0.34, g.y - g.x), flow = fbm(p * 2.1 + vec3(0.0, uTime * 0.035, 0.0));
        float facing = max(0.0, dot(normalize(vN), normalize(vV)));
        vec3 col = mix(c, b, vein);
        col = mix(col, a, 0.85 * smoothstep(0.02, 0.42, flow) * vein);
        col = mix(col, c, 0.75 * smoothstep(0.12, 0.42, -flow));
        float spot = smoothstep(0.34, 0.46, fbm(p * 1.7 + 21.0));
        col = mix(col, c * 0.86, spot * 0.6);
        col = mix(c * 0.9, col, smoothstep(0.0, 0.42, facing));
        // Central is closed: an ember with its outline.
        float w = fwidth(facing), rim = smoothstep(0.24 + w, 0.24 - w, facing);
        col = mix(mix(uEmber * (0.8 + 0.35 * vein), uRim, rim), col, uLit);
        gl_FragColor = vec4(dither(mix(uBase, col, uDim)), 1.0);
      }`,
  }));
  const flames = useMaterial(() => ({
    defines: OCTAVES(),
    uniforms: { b: { value: T.sun[1] }, c: { value: T.sun[2] }, uTime: { value: 0 }, uDim: { value: 1 } },
    vertexShader: /* glsl */ `varying vec2 vP; void main() { vP = position.xy * 1.95; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
    fragmentShader: /* glsl */ `
      uniform vec3 b, c; uniform float uTime, uDim; varying vec2 vP;
      ${NOISE}
      // One ring of tongues: each has its own height, and it breathes.
      float tongues(float a, float n, float seed, float r) {
        float k = a / 6.28318530718 * n, best = 0.0;
        for (int j = -1; j <= 1; j++) {
          float id = floor(k) + float(j), u = mod(id, n), h = hash1(vec3(u, seed, 1.0));
          float tall = 0.16 + 0.42 * h * (0.62 + 0.38 * sin(uTime * (0.5 + 0.9 * hash1(vec3(u, seed, 2.0))) + h * 40.0));
          float up = clamp((r - 0.97) / tall, 0.0, 1.0), lean = 0.55 * (hash1(vec3(u, seed, 3.0)) - 0.5) + 0.2 * sin(uTime * 0.6 + h * 20.0);
          float half_ = 0.95 * pow(1.0 - up, 0.85), d = abs(k - id - 0.5 - lean * up * 1.6), e = fwidth(r) * n * 0.35;
          best = max(best, smoothstep(half_ + e, half_ - e, d) * step(up, 0.999));
        }
        return best;
      }
      void main() {
        float r = length(vP), a = atan(vP.y, vP.x) + 3.14159265;
        if (r < 0.9 || r > 1.75) discard;
        float w = 0.05 * fbm(vec3(vP * 3.0, uTime * 0.2)) ;
        float one = tongues(mod(a + uTime * 0.012 + w, 6.28318), 46.0, 1.0, r), two = tongues(mod(a - uTime * 0.009 - w + 1.0, 6.28318), 31.0, 5.0, r);
        float fade = smoothstep(1.62, 1.0, r);
        float al = 1.0 - (1.0 - 0.46 * one) * (1.0 - 0.36 * two);
        gl_FragColor = vec4(mix(c, b, fade), al * (0.35 + 0.65 * fade) * uDim);
      }`,
    transparent: true, depthWrite: false,
  }));
  const halo = useMaterial(() => glowParams(T.rose));

  useFrame(({ camera }, dt) => {
    const alert = get().alert, on = skin.uniforms.uLit.value = ease(skin.uniforms.uLit.value, lit(), 4, dt);
    skin.uniforms.uTime.value = flames.uniforms.uTime.value = sky.time;
    skin.uniforms.uDim.value = ease(skin.uniforms.uDim.value, alert ? 0.6 : 1, 4, dt);
    flames.uniforms.uDim.value = skin.uniforms.uDim.value * on;
    halo.uniforms.uShow.value = ease(halo.uniforms.uShow.value, lit() * (alert ? 0.6 : 1), 4, dt);
    crown.current!.visible = glow.current!.visible = on > 0.01;
    crown.current!.quaternion.copy(camera.quaternion);
    glow.current!.quaternion.copy(camera.quaternion);
  });

  return (
    <group position={star.pos}>
      <mesh ref={glow} geometry={quad()} material={halo} scale={star.r * 5.6} renderOrder={-5} raycast={() => null} />
      <mesh ref={crown} geometry={quad()} material={flames} scale={star.r * 1.95} renderOrder={-4} raycast={() => null} />
      <mesh
        geometry={ball()}
        material={skin}
        scale={star.r}
        onClick={(e) => tapped(e) && go({ kind: "central" })}
        onPointerOver={() => { live.hover = STAR; }}
        onPointerOut={() => { if (live.hover === STAR) live.hover = null; }}
      />
    </group>
  );
}
