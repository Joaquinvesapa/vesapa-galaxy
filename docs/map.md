# The map

`vesapa-galaxy map` opens a window that shows Central, your projects and every worker, live. This document covers what the
drawings mean, the server written in Rust, the page written in JavaScript, and how a change of state becomes movement.

The texts of the map are in Spanish. They are translated here the first time they appear.

![The map with Central as a star in the center, planets on four orbits, and moons with their labels](images/map-overview.png)

- [The visual language](#the-visual-language)
- [Using it](#using-it)
- [In 3D](#in-3d)
- [Designs](#designs)
- [From hc to the window](#from-hc-to-the-window)
- [The Rust side](#the-rust-side)
- [The page](#the-page)
- [How a change becomes movement](#how-a-change-becomes-movement)
- [How it is checked](#how-it-is-checked)
- [Limits](#limits)

## The visual language

One idea rules the rest: **what moves is working, and what shines needs you.**

### Bodies

| Drawing | What it is |
|---|---|
| Star in the center | Central, with a summary of the workers and the last order you gave |
| Planet | A project. It grows with the number of workers |
| Moon | A worker, around its project |
| Moon with moons | A leader, *Líder*, with its own workers around it |
| Probe with solar panels | A verifier, *Verificador*, around the moon that it reviews. If that run is closed, around the planet |
| Small star in free sky | A task closed today |
| Group of rocks, *Cinturón de asteroides* | Asteroid belt: the quiet projects that have no planet |
| Ship | Something is happening: an order, a report, a worker that arrives or leaves |

The four orbits are a measure of time since the last activity: *ahora* (now: it has workers), *hoy* (less than 24 hours),
*esta semana* (less than 7 days) and *más lejos* (further away).

### States

A state is never only a color. Each one has a color, a sign and, when you or Central should notice it, a frame.

| Word | Meaning | Drawing |
|---|---|---|
| *trabajando* | Working | Bright blue moon that moves and leaves a trail |
| *te necesita* | Needs you | Gold, exclamation mark, diamond around it, with a glow |
| *con error* | Error | Pink, cross, square around it, with a glow |
| *terminó* | Finished, with a report | Dark moon with a green check. *La Central lo tiene que revisar*: Central has to review it |
| *frenó sin avisar* | Stopped without a report | Dark moon, pause sign, thin diamond |

When it needs you, the label says what for, if the agent told: *pide permiso* (asks for permission), *te pregunta* (asks you something) or
*necesita que inicies sesión* (needs you to log in).

While somebody needs you, the rest of the sky goes dim, slows down, and that project stops moving.

![The map in alert: the moons that need attention keep their glow while everything else is dimmed](images/map-needs-you.png)

**Steps.** A worker that reports its steps has phases, like the real moon: with 2 of 4 it is half lit. A worker that reports none is a full moon. A
verifier lights up the cells of its panels instead.

### Planets

There are eight, and each one looks and turns in its own way. Projects get them in this order: Saturn, Jupiter, Neptune, Uranus,
Mars, Earth, Venus and Mercury. The first ones have more real moons, whose names are used as nicknames for the workers. The colors are
muted on purpose, so that none competes with the color of a state.

![The eight planets turning: Jupiter with its spot, Saturn with its rings, Earth with its night lights, Mercury with a faint tail](images/planets.webp)

A planet with workers turns at its normal pace, and one without them almost sleeps.

### Ships

![The four ships of the fleet, seen from above: a small rocket, a tall steel ship, a round freighter and a fighter with crossed wings](images/ships.png)

The four take turns. They have no meaning of their own: what matters is where they go.

- From the star to a planet with **new workers**: it drops their moons.
- To a planet with **closed workers**: it picks them up. When it gets home, they become stars.
- To a planet where somebody **goes back to work**: it carries the order.
- From a planet where somebody **finished**: it brings the report. While there are reports to review, a ship waits beside the star with the
  word *terminó*.
- **Parked** under a planet where somebody needs you.

![A ship leaves the star, goes around a planet and drops two moons, one after the other](images/map-ship.webp)

![A ship picks up two moons; when it reaches the star, two lights leave it and become stars](images/map-close.webp)

The button `?` explains every drawing inside the map.

All this is the same in [3D](#in-3d), with two of the four ships.

## Using it

| You do | It does |
|---|---|
| Click a worker | Opens its detail |
| Click *Abrir terminal* in the detail | Brings its terminal to the front |
| Click a total at the top, like *2 te necesitan* | Goes to the next worker in that state |
| Choose a project in the filter | Dims the others, except whoever needs you |
| Click *+3 más* (3 more) | Opens the list of that project. The map shows up to five workers for each planet |
| Move the pointer near a moon or a label | The sky stops, so that you can click |
| Escape | Closes the detail or the help |

![The detail of a worker: kind, name, state, what it is doing, project, steps, time, branch and the button to open its terminal](images/map-detail.png)

The detail shows what it is doing now, its project, steps, how long it has been running, how long it has waited for you, its
branch, and its relations: which one it depends on, which one it reviews, who reviews it and whom it leads.

The map changes with the window:

- **Wide or almost square:** orbits around the center.
- **Tall:** the star goes to the top, and the orbits open downwards.
- **Small, or too crowded to read:** a list, with what needs you first.

![The map in a vertical window, with the star near the top and the planets below](images/map-vertical.png)

![The list for small windows: one row for each worker, with its state, project and time](images/map-list.png)

If the system asks for less motion (`prefers-reduced-motion`), nothing is animated, and each state appears in its place.

## In 3D

The button *2D / 3D* in the header changes the sky without loading the page again. The map opens in 2D, and after that in the
one you chose last: the browser remembers it. Only the sky changes. The header, the detail with *Abrir terminal*, the help, the
list and the designs are the same, and so is what is shown: states, steps, leaders, verifiers, designs, the asteroid belt and the
tasks closed today.

You travel instead of looking from above:

| You do | It does |
|---|---|
| Click a planet, or its project in the header | Goes there. The names of its workers show when you arrive |
| Click a moon, or a total at the top | Goes there and opens its detail |
| Escape, or *Volver* | Closes the help, and then goes up: from a moon to its planet, and from there to the whole map |
| Left and right arrows, or the buttons at the bottom | Goes to the planet before or after |
| Drag, and turn the wheel | Looks around, and gets closer |

A trip takes from 0.75 to 1.65 seconds, and you can change your mind on the way. If the worker that you are looking at is closed,
you go back to its planet. When somebody needs you its moon turns gold at once, and the camera stays where it is.

Ships fly for the same reasons as in 2D. When a moon or a planet passes under a text, the text moves to a free side or gets a dark background.

The tasks closed today go to free sky, as in 2D: in the whole map you see all of them, whatever the size of the window. A star that is
already there stays when others come. It moves only if the window changes, or if a planet or a text needs its place.

- In a small window there is the same list as always, and the 3D comes back when there is room.
- If the 3D cannot start, or breaks while you use it, the map goes back to 2D and says so. It does not forget that you chose 3D, and
  the button tries again.

## Designs

While a [design](cli.md#design) is active, the map shows it, and only then:

- Under the name of its planet, a mark with the ID of the design. It has a dot while nothing is chosen. A project with an
  active design has a planet, also without workers.
- In the header, the button *Designer*, with how many designs wait for a choice.

Both lead to the view of the designs, which covers the window. There is one tab for each active design, of any project, and each
one remembers its camera and what is selected. It opens on the first proposal, fitted. One that is much taller than the board, such as a long page, is
shown to its width and from its top, and the wheel goes down it; *Ver todo* shows everything.

| You do | It does |
|---|---|
| Drag from anywhere, turn the wheel, slide two fingers, or use the arrows | Moves the board |
| `ctrl` + wheel, or a pinch | Zooms where the pointer is |
| `+`, `-`, `0` | Zoom in, out, and real size |
| `1`, `2`, or a double click | Fits all the proposals, or looks at the selected one |
| `Esc` | Leaves the walk, or the point you were about to mark, or goes back to the map |

In the side panel you choose a proposal (*Elegir esta*) or take the choice back, ask for a change (*Pedir un cambio*), with or
without a point marked on the drawing, see the version before the last change beside the new one (*Ver antes*), undo it
(*Deshacer cambio*), and end the design (*Terminar este diseño*). Each of these leaves an answer for Central, which reads it
with `design wait`. Asking for a change does not edit anything: Central opens the artboard for the designer.

The panel says where a request is, from what the store and `hc` say: it arrived, the designer is on it (the artboard is open for
change), it is done (the artboard was published after it), or there is no designer.

*Recorrer* opens the selected proposal over the whole view, in a frame as wide as the proposal and as tall as there is room,
scaled down when the window is narrower, never enlarged. Its page scrolls with the wheel, as in a browser, so a long page can
[move with the scroll](#proposals-that-move-with-the-scroll). *Volver* or `Esc` go back to the board as it was. A click inside
works (links to the same page, checkboxes, `details`), but the focus comes back to the view right after it, so that `Esc` still
closes: you cannot type in a field of the proposal. To scroll with the keyboard, `Tab` into the page; there `Esc` is the page's,
so go back with `Shift` + `Tab` first. When a new version is published it is loaded, from its top; if the proposal or the design
goes away, the walk closes.

When a proposal changes, only that one is loaded again, in its place. The camera, what you were writing and the focus stay, and
the proposal is marked as just changed. The map underneath is not drawn while the view is open, but its state goes on: if a
worker needs you, the header of the view says so, with a way back.

The address keeps the design (`?design=<id>`), so a reload stays there. An ID that is unknown or has ended shows the map and
says so. A design that cannot be read is left out, and the map says which one.

The artboards are HTML written by an agent. How they are kept away from the rest is in [safety.md](safety.md#the-map-server).

### Proposals that move with the scroll

The same file is shown on the board at its full height, as a still picture, and in *Recorrer* at the height of a screen. A page
tells them apart by that height:

```css
/* outside: the still page, complete, with everything in its final state */
@media (max-height: 3000px) and (prefers-reduced-motion: no-preference) {
  .story { height: 2400px; view-timeline: --story block; }           /* the distance it stays, in px */
  .pinned { position: sticky; top: calc(50vh - 300px); height: 600px; } /* what stays, in px */
  .step { animation: show linear both; animation-timeline: --story; animation-range: contain 0% contain 33%; }
}
```

- Only a page whose `height` in `artboards.json` is over 3000 can do it: a shorter one matches the query on the board too.
  *Recorrer* is never taller than 3000 px of the page.
- It runs no scripts: `position: sticky`, `animation-timeline: scroll()` and `view-timeline` with `animation-range`.
  `animation-timeline` goes after the `animation` shorthand, which resets it.
- Pinned parts and the distances they stay are in px: a screen may be 700 or 2400 px tall.
- With reduced motion the still page is shown.
- `design capture` shows the still page; [`--scroll`](cli.md#design-capture) shows it moving.

## From hc to the window

```mermaid
flowchart LR
    hc["hc events"] -- "something changed" --> server["refresh<br/>in server.rs"]
    timer["every 5 seconds"] --> server
    server --> collect["collect state<br/>in mod.rs"]
    snapshot["hc events<br/>first line"] --> collect
    runs["runs and their reports"] --> collect
    brain["learnings files of the brain"] --> collect
    designs["active designs<br/>in designs.rs"] --> collect
    claude["last order<br/>in order.rs"] --> collect
    collect --> names["planets and moons<br/>in names.rs"]
    names --> same{"Is it<br/>different?"}
    same -- yes --> sse["event to each window"]
    same -- no --> nothing["nothing"]
    sse --> page["page"]
    page -- "open this worker" --> open["herdr-app<br/>in open.rs"]
```

A line of `hc events` does not refresh at once: the server waits until `hc` has been quiet for 250 ms (2 seconds at most), so a
burst of changes gives one refresh. A refresh reads only what changed since the one before: each `meta.json`, whether each
report has text and Central's last order are kept with the dates and size of their file. The report of a closed run is never
read, and a report is read only up to its first character that is not blank. A design is read again when something was
written in its folder.

The page always receives a **complete state**, never a difference. It compares it with the one before. So a lost message does not matter: the next one
has everything.

## The Rust side

It lives in `src/map/`. Each file is also described in [modules.md](modules.md#the-map).

### The state

`collect_map_state` in `src/map/mod.rs` gathers the data, and `build_map_state` turns it into a `MapState`. The second one is a pure function: the same
input gives the same output, so the tests cover it without processes or files. `vesapa-galaxy map --json` prints the result;
its fields are in [cli.md](cli.md#map).

The state of a worker is decided in this order. The first one that matches wins:

1. It has a closing date: it is not a worker. It goes to the list of closed ones, if it was in the last 48 hours.
2. Its terminal is alive and `hc` says `blocked`: `needs`.
3. Alive and `error`: `error`.
4. Alive and `working`, or without a status yet, or it has not finished its first turn: `working`.
5. It has a report with text: `review`.
6. Otherwise: `stopped`.

The terminals of `hc` carry the whole prompt of each agent among their arguments. `HcEventTerminal` in `src/hc.rs` omits `argv` and discards `foreground.argv` for anything other than `vesapa-galaxy central --here`, so prompts are never kept, shown or written in an error. Messages from agents lose their control characters and are cut at 200 characters.

**Central** is a live local terminal that is not a run, runs Claude Code, and either started in the folder of the brain or has `vesapa-galaxy central --here` in the foreground (without `--config-dir` pointing at another brain).

The **leader** of a worker is the run in `parent_run` of its `meta.json`, while that run is open, also when the terminal of the leader is gone. A worker
belongs to the Central that its own chain of terminals reaches. If it reaches none, it takes the one of its leader, or of the leader of its leader.

### The last order

Under the star there is the last thing you asked Central. `hc` does not know it, so `src/map/order.rs` looks in the files of Claude Code:
from the process of the terminal — or, for `central --here`, from the child of the foreground `vesapa-galaxy` process — to the number of its session, and from there to the last part (1 MiB) of its transcript. It skips messages that came
from workers.

These files are internal to Claude Code. If anything is not as expected, there is simply no order on the map. Nothing else depends on it.

### Which projects

A project is shown if the brain has its `learnings/<name>.md`, or if a run of it is on disk or alive. A `projects/` folder of
an earlier version is not read, so a project that only had notes there is not shown until it has a learnings file or a run.
Its planet stays in `map-names.json` and comes back with it, unless another project had to take it meanwhile.

### The names

`src/map/names.rs` gives a planet to each project and a nickname to each worker: a real moon of that planet, or a real probe or telescope for a verifier. Once
given, they do not change, also after restarting. They are kept in `map-names.json`.

- Projects with workers choose first, then the most recent ones.
- With more than eight projects, those without a planet go to the belt. If one of them gets a worker, it takes the planet of the project that has been quiet the longest.
- When a run is closed, its nickname is free again.
- Venus and Mercury have no moons, so their workers have no nickname.

`map --json` shows the names but never gives new ones. Only the server writes the file. A damaged file does not stop the map: it starts again with new names.

### The local server

`src/map/server.rs` and `src/map/http.rs`, over the standard library and threads.

**It starts on demand.** `vesapa-galaxy map` looks for a server in `map-server.json`. If there is one alive, it uses it. If not, it starts another copy of itself
in the background and waits until it answers. A lock prevents two starts at the same time. If the running one belongs to another build of the
program, it is asked to stop and replaced, so an update never shows the old page.

**It ends by itself** 30 seconds after the last window closes, or after 60 seconds if no window ever connects. It notices at
once that a window closed, without waiting for the next write to fail. Each time a window is on its way (the link with the
token is opened, or `vesapa-galaxy map` finds the server and reuses it), the clock starts again, so the new window always has
the whole time to connect.

When it ends, it first closes its port and lets go of `map-server.json`, and only then waits for its threads, which a slow `hc` can hold for some
seconds. So `vesapa-galaxy map` works at any moment: if the old server is ending, a new one starts at once on the same port. Connections
that the old one had not accepted yet are cut, and so is any that brings the token, so nobody gets the address of a server that is about to end. One that it had
already accepted, with the cookie, may still get its answer meanwhile.

**It sleeps while nothing happens.** On Linux, the thread that accepts connections waits with `poll`: a connection, a signal or the end of the idle time
wakes it, and otherwise it looks around once per second. On other systems it looks every 25 ms. A client over the limit of connections gets its
503 in one write that never waits, so it cannot delay the next one.

**It has few routes:**

| Route | What it does |
|---|---|
| `GET /?k=<token>` | Checks the token, leaves it in a cookie named after the port (`vesapa_galaxy_map_4747`) and redirects to `/` |
| `GET /` and its files | The page, which is inside the binary |
| `GET /events` | The stream of events: `state` with the whole state, and `source` when `hc` stops or comes back |
| `POST /open` | Opens the terminal of a worker. The body is `{"slug":"login-flow"}` and nothing else |
| `GET /design/<id>/<file>` | One artboard of an active design; `/design/<id>/previous/<file>`, the version before the last change |
| `POST /design` | What the user does to a design: `{"id","action"}` with `action` `choose` (+ `file`), `unchoose`, `change` (+ `text`, and optionally `file`, `x`, `y`), `undo` (+ `file`) or `end` |

**It is protected**, although it only listens on `127.0.0.1`, because any page in your browser can try to reach a local port:

- A random token of 256 bits for each start, in a file that only you can read. Everything except the first request needs the cookie, which is `HttpOnly` and `SameSite=Strict`. Its name carries the port, so two servers on two ports never overwrite each other's.
- The `Host` header must be `127.0.0.1` or `localhost` with the right port. This stops pages that point their own domain to your computer.
- Opening a terminal and `POST /design` also need the right `Origin` and JSON content.
- The content policy of the page allows only its own scripts, connections and frames. An artboard gets another, stricter one.
- Limits: 8 KiB of headers, 4 KiB of body (12 KiB for `POST /design`), 5 seconds for the whole request, 32 connections and 16 streams.
- The page sends a name and the server looks for the terminal in its own state. It never accepts an address from the page.

**It survives `hc` failing.** If `hc events` ends, it tries again, waiting a bit longer each time, up to 15 seconds. The page says *Sin datos de hc por ahora* (no data from
`hc` for now). If the server itself goes away, the page says *Sin conexión* (no connection) and keeps trying. If the server refuses the page,
as a new one that replaced it after an update does, the browser stops trying and the page says *Esta ventana perdió la conexión
para siempre*: run `vesapa-galaxy map` again.

### Opening windows

`src/map/open.rs` opens two things:

- **The map**, with `omarchy-launch-or-focus-webapp` if it exists, which focuses the window when it is already open, or else with `xdg-open`.
- **The terminal of a worker**, with `herdr-app do pane.focus`. If it has no pane, with `terminal.peek`. Then it asks Hyprland to
  focus the window, if `hyprctl` exists.

Each of those programs has a time limit. `herdr-app` runs in its own process group: when it takes too long the whole group is
killed. Its output goes to private files without a name in the folder of the state, and only the first 64 KiB are read, so a process that it leaves
behind can go on writing and nobody waits for it. The page gives up on its request after 20 seconds.
Error messages never include the address with the token.

## The page

It lives in `web/map/`, with no packages and no build step, except for [the 3D view](#the-3d-view). The binary includes the files. Opened from disk, the same page shows invented data
and has buttons to make things happen.

| File | What it does | Touches the page |
|---|---|---|
| `index.html` | Loads the rest | |
| `page.js` | This sky in particular: where the star and the orbits go in each window shape, and the drawings of the ships | Through `galaxy.js` |
| `shared/galaxy.js` | The engine: state, texts, panel, list, events and the loop that moves everything | Yes |
| `shared/layout.js` | Where each thing goes | No |
| `shared/motion.js` | What changed, the routes of the ships, and who is on the way | No |
| `shared/designs.js`, `designs.css` | The view of the designs | Yes |
| `shared/board.js` | The board of a design: places, camera, and what is loaded again | No |
| `shared/paint.js` | Planets, flames, sparks and flashes on canvas | Only the canvas it is given |
| `shared/data.js` | Invented data for the demo. The server does not serve it | |
| `shared/tokens.css`, `planets.css`, `galaxy.css` | Colors, palettes of the planets and style | |
| `3d/galaxy3d.js` | The 3D sky, compiled from `web/map3d/`. Asked for the first time that you choose 3D | Only inside the sky |

`layout.js`, `motion.js` and `board.js` only receive data and return data, so they are tested with Node, without a browser.

### From data to text

`adaptLiveState` in `galaxy.js` receives the state from the server. It is the only place where texts that come from outside are escaped, so that a worker with
strange characters in its name or message cannot insert anything in the page. A test goes through every field with hostile text.

### Layout

Nothing is placed by hand. Every text is measured first, and then:

1. `system` arranges each planet: the orbit of each moon, the place of each label, and the room that everything takes. Labels do not turn. Each one stays in its place, tied
   to its moon by a thin line.
2. `fitStar` chooses the size of the star and the planets, calling `arrange` to find an angle on its orbit for each project so that nobody touches anybody. The star tries 2, 1.8, 1.6, 1.4, 1.2 and 1 times its base radius, largest first, and never goes below 1. The star goes first: planets give up their extra growth for few projects before the star shrinks (and never grow past `max(1, size * 0.62)` while the star is larger than 1), and never shrink below 1 to keep the star large. Its flames, Central's text, the waiting ship and the glow follow from that size, and an enlarged star only grows as far as the stage has room for it.
3. The engine rehearses the movement at several moments and looks for overlaps.

If something does not fit, it tries other ways, from the mildest to the strongest: less planet growth, a smaller star down to its base size, smaller systems, wider orbits, no nicknames, a compact map, and finally the list. The
map prefers not to be drawn over being hard to read.

**Who was already there does not move.** `seats` gives each moon and each label a place that it keeps until it leaves. Projects keep their angle while there is room, and if
someone has to move, it is the one that grew. Otherwise you would have to look for everything again with each change.

### Paint

The labels are HTML, so they are sharp and can be selected with the keyboard. Moons, orbits and ships are SVG that only moves. Each planet
has a small canvas and is painted again only when its surface moved enough to notice. One big canvas, hidden when nobody is flying, has the light of the engines.

### The engine

One loop moves everything, at 30 frames per second at most. It stops with a hidden tab, in the list, and with reduced motion. There are two clocks:

- one for what never ends (moons that turn, projects that sway), which slows down and stops when you are about to click;
- another one for what has an end (ships, changes of place), which never stops in the middle.

When a new state only changes texts, such as a step or a message, they are replaced in place and nothing is drawn again.

### The 3D view

This part does have packages (three.js, React and React Three Fiber) and is compiled, into one plain script that is committed. So
the program is built without Node, and the page keeps its content policy: nothing inline and nothing from outside. How to
compile it is in [development.md](development.md#the-3d-view).

`galaxy.js` is still in charge. It opens the 3D sky inside the stage with `Galaxy3D.mount`, gives it each new state with what happened
since the one before, and hears from it where the camera goes. In 2D the 3D sky does not exist: it leaves the graphics card.

| File of `web/map3d/src/` | What it does |
|---|---|
| `main.tsx`, `store.ts` | The door to `galaxy.js`, and the state: scene, plan and place of the camera |
| `place.ts` | Where each planet, moon and star goes, so that nobody touches anybody, and whoever was there stays |
| `journey.ts` | Where the camera goes with each click, with Escape, and when somebody leaves |
| `fleet.ts` | The ships: the ways of `motion.js` with their height, and who is in the air |
| `scene/world.ts` | The bodies at each moment: how they turn, glide, come and go |
| `scene/Director.tsx`, `flight.ts`, `labels.ts` | On each frame: the sky, then the camera, then the texts and the stars of today around them |
| `scene/` (the rest) | The drawings |
| `ui/` | The texts over the sky, where you are, and the arrows |

`place.ts`, `journey.ts` and `fleet.ts` do not use three.js, so they are tested with Node, without a browser.

**The ships follow the rules of the flat map**, not a copy of them: `errandsBetween`, `route`, `meetings` and `traffic` of `motion.js`, and
`tripOf` of `galaxy.js`. Those rules work on a plane, and this sky seen from above is that plane.

**It draws only what is needed.** 60 frames per second while the camera travels or a ship flies, and 30 the rest of the time, also on a screen
of 200 Hz. Nothing at all in the list, under the designs or in a hidden window; what was in the air then is over, and later you see how things
are, without ships that come late. The clouds are painted once. Ships that are on the ground cost nothing to the graphics card.

## How a change becomes movement

The rule is: **the new state is drawn at once, in its final place. Movement only decides how each thing gets there from where you were seeing it.** So an
animation that is interrupted, or ten changes in a row, always end in the right state.

```mermaid
flowchart TB
    new["new state arrives"] --> diff["errandsBetween<br/>what happened since the last one"]
    new --> draw["everything is drawn<br/>in its final place"]
    draw --> from["each thing starts<br/>where it was seen"]
    diff --> trips["route<br/>one ship for each project"]
    trips --> traffic["traffic<br/>who waits for the ship"]
    from --> glide["glides to its place"]
    traffic --> glide
    glide --> final["what the state says"]
```

1. **What happened.** `errandsBetween` compares both states and writes one errand for each project: moons to drop, moons to pick up, orders and reports.
2. **The route.** `route` makes one smooth curve from the star, along the orbit of the moons and back. The speed goes down before a curve.
3. **The meetings.** `meetings` works out when the ship passes by each moon. They are dropped or picked up one by one, all within five seconds.
4. **Who waits.** `traffic` keeps the moons that have arrived but are not shown yet, the ones that have gone but can still be seen, and the stars that are waiting to light up. Each entry has an end, so
   nobody stays waiting forever.
5. **The rest glides** for less than two seconds: planets that change orbit, labels that move, colors that change.

Some decisions:

- **Whoever needs you never waits for a ship.** It appears at once.
- At most three ships fly at the same time. Anything else arrives without one.
- After opening the map or reconnecting, the first state is shown without ships: that is how things are, not something that has just happened.

## How it is checked

- The Rust side: tests in each file and in `tests/map.rs`, with a stand-in for `hc` and real connections to the server.
- The page without a browser: `node --test web/map/galaxy.test.mjs`. Escaping of texts, states, errands, smoothness of the routes, and that no moon is ever lost or repeated.
- The 3D view without a browser: `node --test web/map3d/test/*.test.mjs`. Where each thing goes, where the camera goes, and the ways of the ships.
- The 3D view in a browser: `node web/map/check3d.mjs` clicks, sends states and looks at what is really drawn, in Chromium with the graphics card.
- The page in a browser: `node web/map/check.mjs` opens it in Chromium, in 8 window sizes with 149 cases each, and looks for texts or bodies that overlap, and for errors.

How to run them is in [development.md](development.md#checks).

## Limits

- The texts are only in Spanish.
- The 3D view needs WebGL 2, and has only been tried in Chromium.
- It shows one Central. If there are several, the first one.
- Workers on other machines do not appear.
- Metadata from before `parent_run`, or a run without metadata, links a worker to its leader only through the terminals of `hc`. If the terminal of the leader is gone, that worker hangs from the planet.
- The output of `herdr-app` has no limit on the disk, in a file that nobody can see, until it ends: 5 seconds at most for each action, but a process that it leaves behind can go on for longer.
- Artboards run no scripts, so what can be done in one, also in *Recorrer*, is what HTML and CSS do by themselves.
- The fonts are not included. If IBM Plex is not installed, the page uses the ones of the system.
- It can open terminals and record what you decide about a design, but not send messages or close workers. That is on purpose.
