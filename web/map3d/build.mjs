// Compiles the 3D sky to web/map/3d/galaxy3d.js, which is committed. With --check it writes nothing and says whether the
// committed file is what this source gives: node build.mjs [--check]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";

const here = path.dirname(fileURLToPath(import.meta.url)), saved = path.join(here, "../map/3d/galaxy3d.js"), check = process.argv.includes("--check");
const out = check ? fs.mkdtempSync(path.join(os.tmpdir(), "galaxy3d-")) : path.dirname(saved);
let code = 0;
try {
  await build({ root: here, configFile: path.join(here, "vite.config.ts"), logLevel: "warn", build: { outDir: out, emptyOutDir: true } });
  const made = fs.readFileSync(path.join(out, "galaxy3d.js"));
  if (!check) console.log(`web/map/3d/galaxy3d.js: ${(made.length / 1024).toFixed(0)} KiB`);
  else if (fs.existsSync(saved) && made.equals(fs.readFileSync(saved))) console.log("web/map/3d/galaxy3d.js is what web/map3d gives");
  else { console.error("web/map/3d/galaxy3d.js is not what web/map3d gives. Run: pnpm --dir web/map3d build"); code = 1; }
} finally {
  if (check) fs.rmSync(out, { recursive: true, force: true });
}
process.exit(code);
