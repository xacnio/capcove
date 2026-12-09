// Regenerates crates/capcove-engine/resources/games_catalog.json — the embedded snapshot the
// app falls back to before its first live catalog refresh (games_db::refresh_catalog).
// Downloads Discord's detectable-apps list and keeps only the fields detection and
// art need, including third_party_skus for store-based (Steam/Epic/Xbox) detection.
// Drops entries with neither an executable nor a SKU (nothing to match on) and
// omits default-valued fields to keep the embedded blob small.

import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname.replace(/^\/(\w:)/, "$1")), "..");
const OUT = path.join(ROOT, "crates", "capcove-engine", "resources", "games_catalog.json");
const CATALOG_URL = "https://discord.com/api/v9/applications/detectable";

console.log("downloading detectable-apps catalog…");
const resp = await fetch(CATALOG_URL);
if (!resp.ok) {
  console.error(`catalog fetch failed: http ${resp.status}`);
  process.exit(1);
}
const apps = await resp.json();
console.log(`fetched ${apps.length} apps`);

const out = [];
for (const a of apps) {
  const exes = a.executables ?? [];
  const skus = a.third_party_skus ?? [];
  if (exes.length === 0 && skus.length === 0) continue;

  const e = { name: a.name };
  if (a.id) e.id = a.id;
  if (a.icon_hash) e.icon_hash = a.icon_hash;
  if (a.cover_image_hash) e.cover_image_hash = a.cover_image_hash;
  if (exes.length) {
    e.executables = exes.map((x) => {
      const o = { name: x.name };
      if (x.is_launcher) o.is_launcher = true;
      if (x.os) o.os = x.os;
      return o;
    });
  }
  if (skus.length) {
    e.third_party_skus = skus.map((s) => ({ distributor: s.distributor, id: s.id }));
  }
  out.push(e);
}

fs.writeFileSync(OUT, JSON.stringify(out));
const withSkus = out.filter((a) => a.third_party_skus).length;
console.log(`wrote ${out.length} apps (${withSkus} with SKUs) -> ${OUT} (${(fs.statSync(OUT).size / 1048576).toFixed(2)} MB)`);
