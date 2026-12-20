#!/bin/sh
set -eu

output=$1
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
tool="$scratch/tool"
mkdir "$tool"
cp ci/changesets-tool-lock.json "$tool/package-lock.json"
node --input-type=module - "$tool" <<'NODE'
import { readFileSync, writeFileSync } from "node:fs";
const root = process.argv[2];
const locked = JSON.parse(readFileSync(root + "/package-lock.json", "utf8"));
writeFileSync(root + "/package.json", JSON.stringify({ ...locked.packages[""], private: true }));
NODE
(cd "$tool" && npm ci --ignore-scripts)

package="$scratch/source"
mkdir -p "$package/.changeset" "$output"
cp .changeset/* "$package/.changeset/"
if [ -f CHANGELOG.md ]; then cp CHANGELOG.md "$package/"; fi
ln -s "$tool/node_modules" "$package/node_modules"
node --input-type=module - "$package" <<'NODE'
import { readFileSync, writeFileSync } from "node:fs";
const manifest = readFileSync("crates/lapis-terminal-service/Cargo.toml", "utf8");
const version = manifest.match(/^version = "(\d+\.\d+\.\d+)"$/m)?.[1];
if (!version) throw new Error("Missing stable Terminal Host Cargo version");
writeFileSync(process.argv[2] + "/package.json", JSON.stringify({
  name: "@lapismd/terminal-host", version, private: true
}));
NODE
if [ -n "$(find .changeset -type f -name '*.md' ! -name README.md)" ]; then
  (cd "$package" && "$tool/node_modules/.bin/changeset" version)
fi
node --input-type=module - "$package" "$output" <<'NODE'
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
const [packageDir, out] = process.argv.slice(2);
const { version } = JSON.parse(readFileSync(join(packageDir, "package.json"), "utf8"));
if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error("Expected a stable version");
const notes = readdirSync(".changeset").filter(name => name.endsWith(".md") && name !== "README.md");
const remaining = new Set(readdirSync(join(packageDir, ".changeset")));
const consumed = notes.filter(name => !remaining.has(name));
writeFileSync(join(out, "plan.json"), JSON.stringify({ version, consumed }, null, 2) + "\n");
if (consumed.length) {
  const names = ["lapis-terminal-service", "lapis-terminal-rex"];
  let lock = readFileSync("Cargo.lock", "utf8");
  function updateVersion(text, header, name) {
    const pattern = new RegExp(`(^${header}\\nname = "${name}"\\nversion = ")[^"]+(")`, "gm");
    if ([...text.matchAll(pattern)].length !== 1) throw new Error(`Missing version for ${name}`);
    return text.replace(pattern, (_, before, after) => before + version + after);
  }
  for (const name of names) {
    const path = `crates/${name}/Cargo.toml`;
    const candidate = join(out, path);
    mkdirSync(dirname(candidate), { recursive: true });
    writeFileSync(candidate, updateVersion(readFileSync(path, "utf8"), "\\[package\\]", name));
    lock = updateVersion(lock, "\\[\\[package\\]\\]", name);
  }
  writeFileSync(join(out, "Cargo.lock"), lock);
  writeFileSync(join(out, "CHANGELOG.md"), readFileSync(join(packageDir, "CHANGELOG.md")));
}
NODE
