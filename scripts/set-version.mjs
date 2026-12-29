import fs from "node:fs";

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version ?? "")) {
  throw new Error(`Invalid version: ${version}`);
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
const cargo = fs
  .readFileSync(cargoPath, "utf8")
  .replace(/(\[workspace\.package\][\s\S]*?version\s*=\s*")[^"]+(")/, `$1${version}$2`);
fs.writeFileSync(cargoPath, cargo);
