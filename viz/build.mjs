// Bundle src/main.ts into dist/app.js and copy the static files.
import { build } from "esbuild";
import { copyFileSync, mkdirSync } from "node:fs";

mkdirSync("dist", { recursive: true });
await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  format: "iife",
  target: ["es2022"],
  minify: true,
  sourcemap: false,
  outfile: "dist/app.js",
  legalComments: "none",
  logLevel: "info",
});
for (const f of ["index.html", "app.css"]) copyFileSync(`static/${f}`, `dist/${f}`);
