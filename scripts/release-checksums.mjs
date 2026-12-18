#!/usr/bin/env node
// 发布双包 SHA256SUMS 生成与独立校验：
//   生成：node scripts/release-checksums.mjs generate --dir src-tauri/target/release --version 1.12.0
//   校验：node scripts/release-checksums.mjs verify   --dir src-tauri/target/release --version 1.12.0
//   单包：node scripts/release-checksums.mjs verify   --dir <下载目录> --file KimiCodeBar_1.12.0_x64-setup.exe
// 清单格式与 GNU sha256sum 一致（<64位hex><两空格><文件名>），不依赖外部命令。
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function usage() {
  console.error(
    "用法：node scripts/release-checksums.mjs <generate|verify> [--dir <目录>] [--version <x.y.z>] [--manifest <路径>] [--file <文件名> | --setup <路径> --portable <路径>]",
  );
  process.exit(2);
}

function parseArgs(argv) {
  const [command, ...rest] = argv;
  if (command !== "generate" && command !== "verify") usage();
  const opts = {
    command,
    dir: join(root, "src-tauri/target/release"),
    version: null,
    manifest: null,
    file: null,
    setup: null,
    portable: null,
  };
  for (let i = 0; i < rest.length; i += 1) {
    const key = rest[i];
    const value = rest[i + 1];
    if (!value || value.startsWith("--")) usage();
    if (key === "--dir") opts.dir = resolve(value);
    else if (key === "--version") opts.version = value;
    else if (key === "--manifest") opts.manifest = resolve(value);
    else if (key === "--file") opts.file = value;
    else if (key === "--setup") opts.setup = resolve(value);
    else if (key === "--portable") opts.portable = resolve(value);
    else usage();
    i += 1;
  }
  if ((opts.setup || opts.portable) && opts.file) usage();
  if (!opts.version) {
    const cargo = readFileSync(join(root, "src-tauri/Cargo.toml"), "utf8");
    const match = cargo.match(/^version = "([^"]+)"/m);
    if (!match) throw new Error("无法从 src-tauri/Cargo.toml 读取版本号，请显式传 --version");
    opts.version = match[1];
  }
  if (!/^\d+\.\d+\.\d+$/.test(opts.version)) throw new Error(`非法版本号：${opts.version}`);
  opts.manifest ??= join(opts.dir, "SHA256SUMS");
  return opts;
}

function expectedNames(version) {
  return [
    `KimiCodeBar_${version}_x64-setup.exe`,
    `KimiCodeBar_${version}_x64-portable.zip`,
  ];
}

function assertPlainFilename(name) {
  if (!name || basename(name) !== name || name === "." || name === ".." || /[\\/\0]/.test(name)) {
    throw new Error(`清单含非法文件名：${JSON.stringify(name)}`);
  }
}

function sha256File(path) {
  const stat = statSync(path, { throwIfNoEntry: false });
  if (!stat?.isFile()) throw new Error(`缺少文件：${path}`);
  if (stat.size === 0) throw new Error(`文件为空：${path}`);
  const bytes = readFileSync(path);
  return { hash: createHash("sha256").update(bytes).digest("hex"), size: bytes.length };
}

function parseManifest(text) {
  const entries = new Map();
  const lines = text.split("\n");
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i].replace(/\r$/, "");
    if (line.trim() === "") continue;
    const match = line.match(/^([0-9a-fA-F]{64}) ([ *])(.+)$/);
    if (!match) throw new Error(`清单第 ${i + 1} 行格式非法（应为 <64位SHA256><两空格><文件名>）`);
    const [, hash, , name] = match;
    assertPlainFilename(name);
    const key = name.toLowerCase();
    if (entries.has(key)) throw new Error(`清单含重复条目：${name}`);
    entries.set(key, { name, hash: hash.toLowerCase() });
  }
  if (entries.size === 0) throw new Error("清单为空");
  return entries;
}

function sourcePath(opts, name) {
  const [setupName, portableName] = expectedNames(opts.version);
  if (name === setupName && opts.setup) return opts.setup;
  if (name === portableName && opts.portable) return opts.portable;
  return join(opts.dir, name);
}

function generate(opts) {
  const names = expectedNames(opts.version);
  const lines = names.map((name) => {
    const { hash, size } = sha256File(sourcePath(opts, name));
    console.log(`${hash}  ${name} (${size} bytes)`);
    return `${hash}  ${name}`;
  });
  writeFileSync(opts.manifest, `${lines.join("\n")}\n`, "utf8");
  console.log(`已生成 ${opts.manifest}`);
}

function verify(opts) {
  if (!existsSync(opts.manifest)) throw new Error(`缺少清单文件：${opts.manifest}`);
  const entries = parseManifest(readFileSync(opts.manifest, "utf8"));
  let targets;
  if (opts.file) {
    assertPlainFilename(opts.file);
    targets = [opts.file];
  } else {
    targets = expectedNames(opts.version);
    for (const entry of entries.values()) {
      if (!targets.includes(entry.name)) {
        throw new Error(`清单含未预期的条目：${entry.name}（本版本只应包含安装包与便携 ZIP）`);
      }
    }
  }
  for (const name of targets) {
    const entry = entries.get(name.toLowerCase());
    if (!entry) throw new Error(`清单缺少条目：${name}`);
    const actual = sha256File(sourcePath(opts, entry.name));
    if (actual.hash !== entry.hash) {
      throw new Error(`哈希不匹配：${entry.name}\n  清单：${entry.hash}\n  实测：${actual.hash}`);
    }
    console.log(`OK  ${entry.name}  sha256=${actual.hash} (${actual.size} bytes)`);
  }
  console.log(`校验通过：${targets.length} 个文件与 ${opts.manifest} 一致`);
}

try {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.command === "generate") generate(opts);
  else verify(opts);
} catch (error) {
  console.error(`校验失败：${error.message}`);
  process.exit(1);
}
