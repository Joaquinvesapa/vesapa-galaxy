import { useFrame } from "@react-three/fiber";
import { useRef } from "react";
import { BufferGeometry, Color, Euler, Float32BufferAttribute, IcosahedronGeometry, Mesh, Vector3 } from "three";
import { projectAt } from "../journey";
import { get } from "../store";
import { paletteOf } from "../theme";
import { ease, partParams, useMaterial, useShape } from "./kit";
import { BELT, body } from "./world";

const random = (seed: number) => () => ((seed = (seed * 16807) % 2147483647) / 2147483647);

/** Rocks along a stretch of the last orbit, all in one shape: a larger one for each project, up to twelve, and gravel. */
const rocks = (count: number) => {
  const rnd = random(4321), at: number[] = [], normal: number[] = [], big = Math.min(12, Math.max(3, count)), v = new Vector3(), a = new Vector3(), b = new Vector3();
  for (let i = 0; i < big + 44; i++) {
    const large = i < big, q = large ? (i + 0.5) / big : rnd(), x = (q * 2 - 1) * (large ? 0.82 : 0.95), z = (rnd() - 0.5) * (large ? 0.36 : 0.5) * (1 - x * x * 0.6), y = (rnd() - 0.5) * (large ? 0.2 : 0.26);
    const size = large ? 0.075 + 0.05 * rnd() : 0.012 + 0.024 * rnd() ** 2, turn = new Euler(rnd() * 6, rnd() * 6, rnd() * 6), wide = 0.65 + 0.5 * rnd();
    const g = new IcosahedronGeometry(1, large ? 1 : 0), p = g.attributes.position, bump = new Map<string, number>();
    const corner = (k: number) => {
      v.fromBufferAttribute(p, k);
      const key = v.toArray().map((n) => n.toFixed(2)).join();
      if (!bump.has(key)) bump.set(key, 0.74 + 0.42 * rnd());
      return v.clone().multiplyScalar(size * bump.get(key)!).multiply(a.set(wide, 1, 1)).applyEuler(turn).add(b.set(x, y, z));
    };
    for (let k = 0; k < p.count; k += 3) {
      const [c, d, e] = [corner(k), corner(k + 1), corner(k + 2)], n = d.clone().sub(c).cross(e.clone().sub(c)).normalize();
      [c, d, e].forEach((o) => { at.push(o.x, o.y, o.z); normal.push(n.x, n.y, n.z); });
    }
    g.dispose();
  }
  const g = new BufferGeometry();
  g.setAttribute("position", new Float32BufferAttribute(at, 3));
  g.setAttribute("normal", new Float32BufferAttribute(normal, 3));
  return g;
};

/** The quiet projects that have no planet, all together. */
export default function Belt({ count }: { count: number }) {
  const mesh = useRef<Mesh>(null), shape = useShape(() => rocks(count), [count]);
  const stone = useMaterial(() => partParams(paletteOf("")[0].clone().lerp(new Color(paletteOf("")[1]), 0.4), 0.34));
  useFrame((_, dt) => {
    const b = body(BELT);
    if (!b) return;
    const { alert, place } = get(), here = place.kind === "belt" && projectAt(place) !== null;
    mesh.current!.position.copy(b.pos);
    mesh.current!.scale.setScalar(b.reach);
    mesh.current!.rotation.y = Math.PI / 2 - Math.atan2(b.pos.z, b.pos.x); // along its orbit
    stone.uniforms.uDim.value = ease(stone.uniforms.uDim.value, alert ? 0.4 : here ? 1 : 0.8, 4, dt);
  });
  return <mesh ref={mesh} geometry={shape} material={stone} raycast={() => null} />;
}
