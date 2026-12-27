import { Component, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { hasWebGL } from "./env";
import { projectAt } from "./journey";
import { clearShapes } from "./scene/kit";
import Scene from "./scene/Scene";
import { back, forget, goProject, goWorker, leaveWorker, page, set, start, travel, update, useStore, get, type Host } from "./store";
import type { Scene as SceneData } from "./types";
import Labels from "./ui/Labels";
import { Announcer, Travel, Where } from "./ui/Travel";

/** Whatever breaks in the sky, be it the scene, its texts or the way around, takes the page back to the flat map. */
class Guard extends Component<{ children: ReactNode }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  componentDidCatch(error: unknown) { console.error(error); page().failed("broken"); }
  render() { return this.state.failed ? null : this.props.children; }
}

function Sky() {
  const ready = useStore((s) => s.ready);
  return (
    <>
      <div className={`space ${ready ? "ready" : ""}`}><Scene /></div>
      {!ready && <p className="loading">Abriendo el mapa…</p>}
      <div className={ready ? "" : "unready"}><Labels /></div>
      <Where />
      <Travel />
      <Announcer />
    </>
  );
}

/** The 3D sky inside a box of the page. Header, detail, help and notices belong to the page (galaxy.js), which drives it. */
const mount = (box: HTMLElement, scene: SceneData, host: Host, at: { worker: string | null; project: string }) => {
  if (!hasWebGL()) return null;
  let on = true;
  const only = <A extends unknown[]>(call: (...a: A) => void) => (...a: A) => { if (on) call(...a); };
  start(scene, { moved: only(host.moved), jump: only(host.jump), failed: (why) => setTimeout(() => { if (on) host.failed(why); }) }, at); // later: React may be in the middle of a drawing
  const root = createRoot(box);
  root.render(<Guard><Sky /></Guard>);
  return {
    update,
    /** Shows a worker or a project; an empty one is the whole map. */
    visit: goWorker, travel: goProject, step: travel, back, leave: leaveWorker,
    project: () => projectAt(get().place) ?? "",
    run: (running: boolean) => { if (running !== get().running) set({ running }); },
    /** Leaves nothing behind: neither the canvas nor its place in the graphics card. */
    unmount: () => { on = false; root.unmount(); clearShapes(); forget(); },
  };
};

(window as never as Record<string, unknown>).Galaxy3D = { mount };
