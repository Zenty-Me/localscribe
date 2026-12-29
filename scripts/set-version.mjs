import fs from "node:fs";

const raw = process.argv[2];
const version = raw?.startsWith("v") ? raw.slice(1) : raw;
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
  throw new Error(`Invalid stable version: ${raw}`);
}

const confPath = "apps/desktop/src-tauri/tauri.conf.json";
const conf = JSON.parse(fs.readFileSync(confPath, "utf8"));
conf.version = version;
fs.writeFileSync(confPath, `${JSON.stringify(conf, null, 2)}\n`);

const pkgPath = "apps/desktop/package.json";
const pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8"));
pkg.version = version;
fs.writeFileSync(pkgPath, `${JSON.stringify(pkg, null, 2)}\n`);

const cargoPath = "Cargo.toml";
const cargo = fs.readFileSync(cargoPath, "utf8");
const pattern = /(\[workspace\.package\][\s\S]*?version\s*=\s*")[^"]+(")/;
if (!pattern.test(cargo)) {
  throw new Error(`Could not find [workspace.package] version in ${cargoPath}`);
}
fs.writeFileSync(cargoPath, cargo.replace(pattern, `$1${version}$2`));
