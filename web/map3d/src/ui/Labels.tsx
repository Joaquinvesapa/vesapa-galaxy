import type { ReactNode } from "react";
import { projectAt } from "../journey";
import { register, type LabelKind } from "../labelBox";
import { live } from "../live";
import { BELT, DOCK, moonKey, planetKey, STAR } from "../scene/world";
import { go, goProject, useStore } from "../store";
import { plain } from "../text";
import { needsYou, type Worker, type WorkerState } from "../types";

/* The texts of the sky: the same as in the flat map. What comes from outside is written as text, never as HTML; the marks and
 * the text of the belt are drawings and numbers of galaxy.js. Clocks carry the attributes that galaxy.js keeps up to date. */

const BANDS = ["ahora", "hoy", "esta semana", "más lejos"];
const COUNTS: WorkerState[] = ["needs", "error", "working", "review", "stopped"];
const Mark = ({ state }: { state: WorkerState }) => <span className="mark-box" dangerouslySetInnerHTML={{ __html: Galaxy.mark(state) }} />;
const Since = ({ ms }: { ms: number }) => <span className="num" data-since-ms={ms}>{Galaxy.formatDuration(ms)}</span>;
const Ago = ({ ms, text }: { ms?: number | null; text?: string }) => (ms != null ? <span data-ago-ms={ms}>{Galaxy.formatAgo(ms)}</span> : <span>{plain(text ?? "")}</span>);

// Stable callbacks: a label registers once and keeps its place while its text changes.
const refs = new Map<string, (el: HTMLElement | null) => void | (() => void)>();
const refOf = (kind: LabelKind, id: string) => {
  const key = `${kind}:${id}`;
  if (!refs.has(key)) {
    const add = register(kind, id);
    refs.set(key, (el) => { const off = add(el); return () => { off?.(); refs.delete(key); }; });
  }
  return refs.get(key)!;
};
const hover = (key: string) => ({
  onPointerEnter: () => { live.hover = key; live.wake(); },
  onPointerLeave: () => { if (live.hover === key) live.hover = null; live.wake(); },
});

function Central() {
  const c = useStore((s) => s.scene.central), workers = useStore((s) => s.scene.workers), open = c.open !== false, order = plain(c.order);
  return (
    <button type="button" ref={refOf("central", STAR)} className={`label central-label central ${open ? "" : "central-off"}`} onClick={() => go({ kind: "central" })} {...hover(STAR)}>
      <span className="c-name slug">Central</span>
      <span className="c-state">{plain(c.state)}</span>
      <span className="c-sum">{Galaxy.summary(workers)}</span>
      {order && <span className="c-order" title={order}>“{order}”</span>}
      {order && (c.orderAtMs != null || c.ago) && <span className="c-ago">tu última orden, <Ago ms={c.orderAtMs} text={c.ago} /></span>}
    </button>
  );
}

function Planet({ id }: { id: string }) {
  const p = useStore((s) => s.projects.get(id)), place = useStore((s) => s.place), all = useStore((s) => s.scene.workers), more = useStore((s) => s.plan.more.get(id)), at = projectAt(place);
  if (!p) return null;
  const mine = all.filter((w) => w._rawProject === id);
  const look = place.kind === "planet" && at === id ? "here" : (at !== null && at !== id) || place.kind === "central" ? "other" : "";
  return (
    <div ref={refOf("planet", planetKey(id))} data-attn={mine.some(needsYou) || undefined} className={`label planet ${mine.length ? "" : "quiet"} ${look}`} {...hover(planetKey(id))}>
      <button type="button" className="p-go" onClick={() => goProject(id)}>
        <span className="p-name slug">{id}</span>
        <span className="p-meta">
          {p.planet && <i className="alias">{p.planet}</i>}
          {mine.length ? (
            <span className="p-count" title={Galaxy.summary(mine)}>
              {COUNTS.map((s) => { const n = mine.filter((w) => w.state === s).length; return n > 0 && <span key={s}><Mark state={s} />{n}</span>; })}
            </span>
          ) : <Ago ms={p.lastActivityMs} text={p.ago} />}
        </span>
      </button>
      {!!more && <button type="button" className="p-more" data-more={id}>+{more} más</button>}
      {p.designs?.map((d) => <button key={d._rawId} type="button" className={`p-design${d.wait ? " wait" : ""}`} data-design={d._rawId}>{d._rawId}</button>)}
    </div>
  );
}

function Moon({ id }: { id: string }) {
  const w = useStore((s) => s.workers.get(id) ?? s.gone.get(id)?.worker) as Worker | undefined, here = useStore((s) => s.workers.has(id)), picked = useStore((s) => s.place.kind === "moon" && s.place.id === id);
  if (!w) return null;
  return (
    <button type="button" ref={refOf("worker", moonKey(id))} data-attn={needsYou(w) || undefined} data-open={here ? id : undefined} className={`label worker st-${w.state} ${picked ? "selected" : ""}`} {...hover(moonKey(id))}>
      <span className="l-name"><span className="slug">{id}</span>{w.alias && <> <i className="alias">{plain(w.alias)}</i></>}</span>
      <span className="l-state"><Mark state={w.state} /><span>{Galaxy.stateText(w)}</span>{w.steps && w.state !== "review" && <span className="num">{w.steps[0]}/{w.steps[1]}</span>}{w.createdAtMs != null && <Since ms={w.createdAtMs} />}</span>
      {needsYou(w) && w.reason && <span className="l-reason">{plain(w.reason)}</span>}
    </button>
  );
}

const Fixed = ({ kind, id, children }: { kind: LabelKind; id: string; children: ReactNode }) => <span ref={refOf(kind, id)} className="label band">{children}</span>;

export default function Labels() {
  const plan = useStore((s) => s.plan), gone = useStore((s) => s.gone), reviews = useStore((s) => s.scene.workers.filter((w) => w.state === "review").length), belt = useStore((s) => s.place.kind === "belt");
  return (
    <div className="labels3d">
      {BANDS.map((b, i) => <Fixed key={b} kind="band" id={String(i)}>{b}</Fixed>)}
      <Central />
      {reviews > 0 && <button type="button" ref={refOf("dock", DOCK)} className="label dock-label" data-jump="review" {...hover(DOCK)}><span className="slug">{Galaxy.dockLabel(reviews)}</span></button>}
      {plan.planets.map((p) => <Planet key={p.id} id={p.id} />)}
      {plan.belt && <button type="button" ref={refOf("belt", BELT)} className={`label planet quiet ${belt ? "here" : ""}`} data-more="" dangerouslySetInnerHTML={{ __html: Galaxy.beltLabel(plan.belt.count) }} />}
      {[...plan.moons.map((m) => m.id), ...gone.keys()].map((id) => <Moon key={id} id={id} />)}
    </div>
  );
}
