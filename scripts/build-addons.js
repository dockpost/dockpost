// Builds every add-on in addons/ into dist-addons/<id>/, and fetches the views that live in
// repositories of their own as packages, dist-addons/<id>.zip: development builds load both.
import { createHash } from "node:crypto";
import { copyFileSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { svelte } from "@sveltejs/vite-plugin-svelte";
import { build, defaultClientConditions } from "vite";

const root = fileURLToPath(new URL("..", import.meta.url));

// Built aside and swapped in at the end: `tauri dev` compiles the app, which embeds
// dist-addons, while this runs, and must never find the folder empty.
const next = `${root}dist-addons.next`;
rmSync(next, { recursive: true, force: true });
for (const dir of readdirSync(`${root}addons`)) {
  const manifest = readFileSync(`${root}addons/${dir}/addon.toml`, "utf8");
  const id = /^id\s*=\s*"([^"]+)"/m.exec(manifest)?.[1];
  if (!id) throw new Error(`addons/${dir}/addon.toml has no id`);
  const outDir = `${next}/${id}`;
  await build({
    configFile: false,
    root: `${root}addons/${dir}`,
    base: "./",
    logLevel: "warn",
    plugins: [svelte()],
    resolve: { conditions: ["source", ...defaultClientConditions] },
    build: { outDir, emptyOutDir: true, target: "es2022" },
  });
  copyFileSync(`${root}addons/${dir}/addon.toml`, `${outDir}/addon.toml`);
}

// Dockpost's own views from their own repositories, at the version development builds and
// tests run; registry/v2/index.json says where each package is and what it must hash to.
const PINNED = { "dockpost.calendar": "0.1.0", "dockpost.tasks": "0.1.0" };
// A local build of one, such as DOCKPOST_LOCAL_ADDONS=../dockcalendar/dist, replaces its package.
for (const dir of (process.env.DOCKPOST_LOCAL_ADDONS ?? "").split(",").filter(Boolean)) {
  const id = /^id\s*=\s*"([^"]+)"/m.exec(readFileSync(`${dir}/addon.toml`, "utf8"))?.[1];
  if (!id) throw new Error(`${dir}/addon.toml has no id`);
  cpSync(dir, `${next}/${id}`, { recursive: true });
  delete PINNED[id];
}
const index = JSON.parse(readFileSync(`${root}registry/v2/index.json`, "utf8"));
const cache = `${root}target/addon-packages`;
mkdirSync(cache, { recursive: true });
for (const [id, version] of Object.entries(PINNED)) {
  const release = index.addons.find((l) => l.id === id)?.versions.find((v) => v.version === version);
  if (!release) throw new Error(`${id} ${version} is not in registry/v2/index.json`);
  const cached = `${cache}/${id}-${version}.zip`;
  const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
  if (!existsSync(cached) || sha256(readFileSync(cached)) !== release.sha256) {
    const response = await fetch(release.url);
    if (!response.ok) throw new Error(`${release.url}: ${response.status}`);
    const bytes = Buffer.from(await response.arrayBuffer());
    if (sha256(bytes) !== release.sha256) throw new Error(`${release.url} does not match its sha256`);
    writeFileSync(cached, bytes);
  }
  copyFileSync(cached, `${next}/${id}.zip`);
}

rmSync(`${root}dist-addons`, { recursive: true, force: true });
renameSync(next, `${root}dist-addons`);
