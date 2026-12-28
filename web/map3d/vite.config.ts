import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const BANNER = `/* The 3D sky of the map. Generated from web/map3d: change it there and run "pnpm build".
 * It carries these packages, all under the MIT License below:
 * three.js, Copyright 2010-2026 three.js authors. React, React DOM, scheduler and use-sync-external-store, Copyright Meta
 * Platforms, Inc. and affiliates. React Three Fiber, its-fine and react-use-measure, Copyright 2019-2025 Poimandres. zustand and
 * suspend-react, Copyright 2019-2021 Paul Henschel. buffer, Copyright Feross Aboukhadijeh and other contributors. base64-js,
 * Copyright 2014 Jameson Little. Babel runtime, Copyright 2014-present Sebastian McKenzie and other contributors.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation
 * files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy,
 * modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software
 * is furnished to do so, subject to the following conditions: The above copyright notice and this permission notice shall be
 * included in all copies or substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
 * EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
 * NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
 * IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
 * DEALINGS IN THE SOFTWARE. */`;

// One plain script, not a module: the page also works from disk, and "cargo install" needs no Node.
export default defineConfig({
  plugins: [react()],
  define: { "process.env.NODE_ENV": '"production"' },
  build: {
    target: "chrome120",
    lib: { entry: "src/main.tsx", name: "Galaxy3DBundle", formats: ["iife"], fileName: () => "galaxy3d.js" },
    outDir: "../map/3d",
    emptyOutDir: true,
    chunkSizeWarningLimit: 1600,
    rollupOptions: { output: { postBanner: BANNER } },
  },
});
