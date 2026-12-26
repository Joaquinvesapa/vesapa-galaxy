+++
task = "bigger-sun"
size = "medium"
risk = []

[[criteria]]
id = "C1"
text = "The star is drawn at twice its old size when there is room, and takes the largest smaller size (never below the old one) when there is not. New tests in web/map/galaxy.test.mjs cover both, and that no planet gets the extra size for few projects beyond 1.24 times while the star is at twice its size"
kind = "command"
run = "node --test web/map/galaxy.test.mjs"
fails_before = true

[[criteria]]
id = "C2"
text = "Nothing overlaps and there are no errors in the 1144 cases of the layout check"
kind = "command"
run = "node web/map/check.mjs"

[[criteria]]
id = "C3"
text = "The user sees captures of the real page with the larger star (one project, four projects, many projects with an alert, and a vertical window) and agrees that it looks like the size 'Grande' of the demo"
kind = "human"

[[slices]]
id = "T1"
covers = ["C1", "C2", "C3"]
files = [
  "web/map/page.js",
  "web/map/index.html",
  "web/map/shared/layout.js",
  "web/map/shared/galaxy.js",
  "web/map/shared/galaxy.css",
  "web/map/galaxy.test.mjs",
  "docs/map.md",
  "docs/modules.md",
]
+++
# bigger-sun

## Request

> quiero que hagamos que el sol sea mucho mas grande, sea mas imponente porque ahora mismo se ve como chiquitito y no parece el centro del sistema solar. [...] me gusta el modo 'Grande' quiero que vayamos con ese formato

## Out of scope

- Moving the star in vertical windows. It grows there only as far as the space above it allows.
- The size selector of the demo, and the size "Imponente".
- New pictures for the README and the documents.

## Proof

## Decisions

- The user compared three sizes in a demo and chose "Grande": up to twice the old radius, with a finer surface, a soft halo and shorter flames for its size.

## Log

- **L1** (2026-12-26T17:26:01Z): criteria approved (medium). User: "Si dale nomas"
