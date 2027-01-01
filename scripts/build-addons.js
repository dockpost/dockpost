// Fetches Dockpost's own add-ons that live in repositories of their own as packages into
// dist-addons/<id>.zip, which development builds and the core's tests load.
import { createHash } from "node:crypto";
import { copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));

// Built aside and swapped in at the end: `tauri dev` compiles the app, which embeds
// dist-addons, while this runs, and must never find the folder empty.
const next = `${root}dist-addons.next`;
rmSync(next, { recursive: true, force: true });
mkdirSync(next);

// The version of each that development builds and tests run; registry/v2/index.json says where each package is and what it must hash to.
const PINNED = {
  "dockpost.mail-classic": "0.17.2",
  "dockpost.calendar": "0.7.0",
  "dockpost.tasks": "0.5.0",
  "dockpost.contacts": "0.1.1",
  "dockpost.newsletters": "0.1.1",
  "dockpost.jmap": "0.13.1",
  "dockpost.graph": "0.13.0",
  "dockpost.imap": "0.3.0",
};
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
