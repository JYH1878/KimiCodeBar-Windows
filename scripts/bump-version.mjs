#!/usr/bin/env node
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";

export const root = fileURLToPath(new URL("../", import.meta.url));
export const semver = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;

export function versions(dir = root) {
  const read = name => readFileSync(resolve(dir, name), "utf8");
  const result = new Map();
  for (const name of ["package.json", "package-lock.json", "src-tauri/tauri.conf.json"]) {
    const text = read(name);
    const obj = JSON.parse(text);
    const fields = [obj.version];
    if (name === "package-lock.json") fields.push(obj.packages[""].version);
    result.set(name, { text, fields, update(version) {
      obj.version = version;
      if (fields.length === 2) obj.packages[""].version = version;
      let count = 0;
      const updated = text.replace(/("version"\s*:\s*")[^"]+"/g, (match, prefix) =>
        ++count <= fields.length ? prefix + version + '"' : match);
      if (!isDeepStrictEqual(JSON.parse(updated), obj)) throw Error(name + " unexpected version layout");
      return updated;
    } });
  }
  for (const name of ["src-tauri/Cargo.toml", "src-tauri/Cargo.lock"]) {
    const text = read(name);
    const sections = text.split(/(?=^\[)/m).filter(section =>
      /^\[{1,2}package\]{1,2}\s*$/m.test(section) && /^name\s*=\s*"kimicodebar"\s*$/m.test(section));
    if (sections.length !== 1) throw Error(name + " expected one kimicodebar package");
    const [section] = sections;
    const re = /^(version\s*=\s*")([^"]+)"/m;
    const match = section.match(re);
    if (!match) throw Error(name + " missing version");
    result.set(name, { text, fields: [match[2]], update(version) {
      return text.replace(section, () => section.replace(re, (_, prefix) => prefix + version + '"'));
    } });
  }
  return result;
}

export function checkVersions(files, tag) {
  const expected = files.get("package.json").fields[0];
  if (!semver.test(expected)) throw Error("invalid version " + expected);
  for (const [name, { fields }] of files) {
    if (fields.some(value => value !== expected)) throw Error(name + " expected " + expected);
  }
  if (tag !== undefined && tag !== "v" + expected) throw Error("expected tag v" + expected);
}

export function bump(version, dir = root) {
  if (!semver.test(version)) throw Error("npm run bump -- X.Y.Z");
  const files = versions(dir);
  const changes = [...files].filter(([, file]) => file.fields.some(value => value !== version))
    .map(([name, file]) => [resolve(dir, name), file.update(version)]);
  for (const [path, data] of changes) writeFileSync(path, data);
  checkVersions(versions(dir), "v" + version);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  bump(process.argv[2]);
  console.log("Version " + process.argv[2] + " synchronized.");
}
