import { neighbour, projectAt } from "../journey";
import { back, goHome, goProject, travel, useStore } from "../store";
import { plain } from "../text";

// Phosphor Icons, the same set as the rest of the page.
const ICONS = {
  left: "M165.66,202.34a8,8,0,0,1-11.32,11.32l-80-80a8,8,0,0,1,0-11.32l80-80a8,8,0,0,1,11.32,11.32L91.31,128Z",
  right: "M181.66,133.66l-80,80a8,8,0,0,1-11.32-11.32L164.69,128,90.34,53.66a8,8,0,0,1,11.32-11.32l80,80A8,8,0,0,1,181.66,133.66Z",
};
const Icon = ({ name }: { name: keyof typeof ICONS }) => <svg className="icon" width={16} height={16} viewBox="0 0 256 256" fill="currentColor" aria-hidden="true"><path d={ICONS[name]} /></svg>;

const BELT_NAME = "Cinturón de asteroides";

/** Where you are, and the way back. */
export function Where() {
  const place = useStore((s) => s.place), projects = useStore((s) => s.projects), worker = useStore((s) => (s.place.kind === "moon" ? s.workers.get(s.place.id) : undefined)), at = projectAt(place);
  if (place.kind === "overview") return null;
  return (
    <nav className="where" aria-label="Dónde estás">
      <button type="button" className="where-back" onClick={back}><Icon name="left" /> Volver</button>
      <ol>
        <li><button type="button" onClick={goHome}>Galaxia</button></li>
        {place.kind === "central" && <li aria-current="location">Central</li>}
        {place.kind === "belt" && <li aria-current="location">{BELT_NAME}</li>}
        {place.kind === "planet" && <li aria-current="location">{at} <i>{projects.get(place.id)?.planet}</i></li>}
        {place.kind === "moon" && <li><button type="button" onClick={() => goProject(place.project)}>{at}</button></li>}
        {worker && <li aria-current="location">{worker._rawId} <i>{plain(worker.alias)}</i></li>}
      </ol>
    </nav>
  );
}

/** The next planet and the one before, with their names: you always know where the arrow takes you. */
export function Travel() {
  const place = useStore((s) => s.place), plan = useStore((s) => s.plan), at = projectAt(place);
  if (!plan.planets.length) return null;
  const before = neighbour(place, -1, plan), after = neighbour(place, 1, plan);
  return (
    <nav className="travel" aria-label="Viajar entre planetas">
      <button type="button" onClick={() => travel(-1)} aria-label={`Planeta anterior: ${before.id}`}><Icon name="left" /> <span>{before.id}</span></button>
      <ol aria-hidden="true">{plan.planets.map((p) => <li key={p.id} className={p.id === at ? "on" : ""} />)}</ol>
      <button type="button" onClick={() => travel(1)} aria-label={`Planeta siguiente: ${after.id}`}><span>{after.id}</span> <Icon name="right" /></button>
    </nav>
  );
}

export function Announcer() {
  const text = useStore((s) => {
    const p = s.place, alias = p.kind === "moon" ? plain(s.workers.get(p.id)?.alias ?? "") : p.kind === "planet" ? s.projects.get(p.id)?.planet : "";
    if (p.kind === "moon" || p.kind === "planet") return `Estás en ${p.id}${alias ? `, ${alias}` : ""}`;
    return p.kind === "central" ? "Estás en Central" : p.kind === "belt" ? `Estás en ${BELT_NAME}` : "Vista general";
  });
  return <p className="sr" role="status">{text}</p>;
}
