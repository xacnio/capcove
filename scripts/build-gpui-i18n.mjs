// Builds the English -> Turkish lookup the GPUI app uses from the web locales.
import { writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import en from "../src/locales/en.js";
import tr from "../src/locales/tr.js";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const out = {};

function walk(a, b) {
  for (const [key, value] of Object.entries(a)) {
    const other = b?.[key];
    if (typeof value === "string" && typeof other === "string") {
      if (value !== other && !(value in out)) out[value] = other;
    } else if (value && typeof value === "object") {
      walk(value, other);
    }
  }
}
walk(en, tr);

const sorted = Object.fromEntries(Object.entries(out).sort(([x], [y]) => x.localeCompare(y)));
writeFileSync(path.join(ROOT, "src/bin/capcove-gpui/i18n/tr.json"), JSON.stringify(sorted, null, 1) + "\n");
console.log(`${Object.keys(sorted).length} strings`);
