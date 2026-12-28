import { Canvas } from "@react-three/fiber";
import { useEffect, useState } from "react";
import { lite, reducedMotion } from "../env";
import { live } from "../live";
import { page, useStore } from "../store";
import Belt from "./Belt";
import Director from "./Director";
import Moon from "./Moon";
import Pace from "./Pace";
import Planet from "./Planet";
import Ships from "./Ships";
import Sky from "./Sky";
import Star from "./Star";
import { FOV } from "./world";

/** Who is in the sky. It reads the plan inside the canvas, so a body and its drawing always come and go together. */
function Bodies() {
  const plan = useStore((s) => s.plan), gone = useStore((s) => s.gone), moons = [...plan.moons.map((m) => m.id), ...gone.keys()];
  return (
    <>
      {plan.planets.map((p) => <Planet key={`${p.id} ${p.name}`} id={p.id} name={p.name} busy={p.band === 0} />)}
      {moons.map((id) => <Moon key={id} id={id} />)}
      {plan.belt && <Belt count={plan.belt.count} />}
    </>
  );
}

export default function Scene() {
  const [still, setStill] = useState(reducedMotion.matches), running = useStore((s) => s.running);
  useEffect(() => {
    const change = () => setStill(reducedMotion.matches);
    reducedMotion.addEventListener("change", change);
    return () => reducedMotion.removeEventListener("change", change);
  }, []);
  return (
    <Canvas
      flat
      linear
      dpr={[1, lite() ? 1.75 : 2]}
      frameloop={still && running ? "demand" : "never"}
      gl={{ antialias: true, powerPreference: "high-performance" }}
      camera={{ fov: FOV, near: 0.2, far: 2400, position: [0, 80, 160] }}
      aria-hidden="true"
      onCreated={({ gl }) => gl.domElement.addEventListener("webglcontextlost", () => page().failed("lost"))}
      onPointerLeave={() => { live.hover = null; }}
    >
      {running && !still && <Pace />}
      <Director />
      <Sky />
      <Star />
      <Bodies />
      <Ships />
    </Canvas>
  );
}
