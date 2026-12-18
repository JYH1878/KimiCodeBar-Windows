#!/usr/bin/env node
// 第二阶段原生验收一键复跑（真实 WebView2 设置窗 + 真实 EXE 启动/重启 + v1.12.0 升级）：
//   node scripts/verify-phase-two-native.mjs
//   node scripts/verify-phase-two-native.mjs --expect-wrong   # 故意给错期望，验证退出非零
// 全程使用 target/tmp-test/phase2-native-probe-<pid>/ 隔离目录与独立凭据服务，结束自动清理。
import { DatabaseSync } from "node:sqlite";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { renderStopOwnedProcessesScript } from "./phase-two-native-cleanup.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cargoBin = join(process.env.USERPROFILE ?? "", ".cargo/bin");
const env = {
  ...process.env,
  PATH: `${cargoBin};${process.env.PATH ?? ""}`,
  RUSTUP_HOME: process.env.RUSTUP_HOME ?? join(process.env.USERPROFILE ?? "", ".rustup"),
  CARGO_HOME: process.env.CARGO_HOME ?? join(process.env.USERPROFILE ?? "", ".cargo"),
  TEMP: join(root, "target/tmp-test"),
  TMP: join(root, "target/tmp-test"),
};
delete env.KIMICODEBAR_UPDATE_FIXTURES;

const expectWrong = process.argv.includes("--expect-wrong");
const work = join(root, `target/tmp-test/phase2-native-probe-${process.pid}`);
const fixture = join(root, "src-tauri/tests/fixtures/upgrade/v1.12.0");
const service = `KimiCodeBar-Phase2Probe-${process.pid}`;
const KIMI_A = "11111111-1111-4111-8111-111111111111";
const OAUTH = "22222222-2222-4222-8222-222222222222";
const DEEPSEEK = "33333333-3333-4333-8333-333333333333";
const GLM = "44444444-4444-4444-8444-444444444444";
const LEGACY = "55555555-5555-4555-8555-555555555555";
const KIMI_B = "77777777-7777-4777-8777-777777777777";
const ACCOUNT_ORDER = [OAUTH, KIMI_A, DEEPSEEK, GLM, LEGACY, KIMI_B];
const version = readFileSync(join(root, "src-tauri/Cargo.toml"), "utf8").match(/^version = "([^"]+)"/m)?.[1];
if (!version) throw new Error("无法读取 src-tauri/Cargo.toml 版本号");
const standardArtifacts = [
  join(root, "src-tauri/target/release/kimicodebar.exe"),
  join(root, `src-tauri/target/release/bundle/nsis/KimiCodeBar_${version}_x64-setup.exe`),
  join(root, `src-tauri/target/release/KimiCodeBar_${version}_x64-portable.zip`),
  join(root, "src-tauri/target/release/SHA256SUMS"),
];

function resolveCmd(cmd) {
  if (process.platform === "win32" && (cmd === "npm" || cmd === "npx")) return `${cmd}.cmd`;
  return cmd;
}

function run(cmd, args, options = {}) {
  const needsShell = process.platform === "win32" && (cmd === "npm" || cmd === "npx");
  const r = spawnSync(needsShell ? cmd : resolveCmd(cmd), args, {
    cwd: root,
    env: { ...env, ...options.env },
    encoding: "utf8",
    shell: needsShell,
    ...options,
  });
  if (r.error) process.stderr.write(`${r.error.message}\n`);
  if (r.stdout) process.stdout.write(r.stdout);
  if (r.stderr) process.stderr.write(r.stderr);
  return r.status ?? 1;
}

function must(cmd, args, options = {}) {
  const code = run(cmd, args, options);
  if (code !== 0) throw new Error(`命令失败（退出 ${code}）：${cmd} ${args.join(" ")}`);
}

function writeJson(path, value) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, JSON.stringify(value, null, 2));
}

function sha256File(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

function snapshotStandardArtifacts() {
  return new Map(standardArtifacts.map((path) => [path, sha256File(path)]));
}

function assertStandardArtifactsUnchanged(before) {
  for (const [path, hash] of before) {
    const actual = sha256File(path);
    if (actual !== hash) {
      throw new Error(`标准发布产物被原生探针改写：${path}\n  前：${hash}\n  后：${actual}`);
    }
  }
  console.log("✓ 标准 EXE、双包与 SHA256SUMS 前后哈希一致");
  for (const [path, hash] of before) console.log(`  ${hash}  ${path}`);
}

function yesterdayMs() {
  const d = new Date();
  d.setDate(d.getDate() - 1);
  d.setHours(10, 0, 0, 0);
  return d.getTime();
}

function usageLine(tokens, ts) {
  return JSON.stringify({
    type: "usage.record",
    model: "kimi-code/k3",
    usage: { inputOther: tokens, output: 0, inputCacheRead: 0, inputCacheCreation: 0 },
    usageScope: "turn",
    time: ts,
  });
}

function writeHome(baseDir, folderName, key, lines) {
  const home = join(baseDir, folderName);
  const wireDir = join(home, "sessions/wd_x/session_y/agents/main");
  mkdirSync(wireDir, { recursive: true });
  writeFileSync(join(home, "config.toml"), `[providers."managed:kimi-code"]\napi_key = "${key}"\n`);
  writeFileSync(join(wireDir, "wire.jsonl"), `${lines.join("\n")}\n`);
}

function prepareConfig(
  name,
  { extraDirs = [], addSecondAccount = false, staleLegacy = true, keepFixtureTimestamps = false } = {},
) {
  const dir = join(work, name);
  const config = join(dir, "config");
  mkdirSync(config, { recursive: true });
  for (const sub of ["wsl", "appdata", "webview", "home"]) mkdirSync(join(dir, sub), { recursive: true });
  for (const file of [
    "settings.json",
    `cache-${KIMI_A}.json`,
    `cache-${OAUTH}.json`,
    `cache-${DEEPSEEK}.json`,
    `cache-${GLM}.json`,
    `cache-${LEGACY}.json`,
    `history-${KIMI_A}.json`,
    `history-${OAUTH}.json`,
  ]) {
    cpSync(join(fixture, file), join(config, file));
  }
  const now = Math.floor(Date.now() / 1000);
  if (!keepFixtureTimestamps) {
    for (const id of [KIMI_A, OAUTH, DEEPSEEK, GLM]) {
      const p = join(config, `cache-${id}.json`);
      const cache = JSON.parse(readFileSync(p, "utf8"));
      cache.fetched_at = now - 30;
      writeJson(p, cache);
    }
    if (!staleLegacy) {
      const p = join(config, `cache-${LEGACY}.json`);
      const cache = JSON.parse(readFileSync(p, "utf8"));
      cache.fetched_at = now - 30;
      writeJson(p, cache);
    }
  }
  const settings = JSON.parse(readFileSync(join(config, "settings.json"), "utf8"));
  settings.hotkey = null;
  settings.widget_enabled = false;
  settings.autostart = false;
  settings.language = "zh";
  settings.extra_scan_dirs = extraDirs;
  if (addSecondAccount) {
    settings.accounts.push({
      id: KIMI_B,
      name: "账号 B",
      login_method: "api_key",
      provider: "kimi",
    });
  }
  writeJson(join(config, "settings.json"), settings);
  return { dir, config, home: join(dir, "home") };
}

function seedCredentials(action) {
  mkdirSync(work, { recursive: true });
  const ps1 = join(work, "creds.ps1");
  const entries = [
    [KIMI_A, "sk-kimi-probe-account1"],
    [KIMI_B, "sk-kimi-probe-account2"],
    [DEEPSEEK, "sk-probe-deepseek-dummy"],
    [GLM, "probe-glm-dummy-key-0001"],
  ];
  const lines = [
    "param([string]$Action, [string]$Service)",
    "$ErrorActionPreference = 'Stop'",
    "Add-Type @'",
    "using System;",
    "using System.Runtime.InteropServices;",
    "public static class ProbeCred {",
    "  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]",
    "  public struct CREDENTIAL {",
    "    public uint Flags; public uint Type; public IntPtr TargetName; public IntPtr Comment;",
    "    public System.Runtime.InteropServices.ComTypes.FILETIME LastWritten;",
    "    public uint CredentialBlobSize; public IntPtr CredentialBlob; public uint Persist;",
    "    public uint AttributeCount; public IntPtr Attributes; public IntPtr TargetAlias; public IntPtr UserName;",
    "  }",
    "  [DllImport(\"advapi32.dll\", CharSet = CharSet.Unicode, SetLastError = true)]",
    "  public static extern bool CredWriteW(ref CREDENTIAL cred, uint flags);",
    "  [DllImport(\"advapi32.dll\", CharSet = CharSet.Unicode, SetLastError = true)]",
    "  public static extern bool CredDeleteW(string target, uint type, uint flags);",
    "  [DllImport(\"advapi32.dll\", CharSet = CharSet.Unicode, SetLastError = true)]",
    "  public static extern bool CredReadW(string target, uint type, uint flags, out IntPtr credential);",
    "  [DllImport(\"advapi32.dll\")]",
    "  public static extern void CredFree(IntPtr buffer);",
    "}",
    "'@",
    `$entries = @(${entries.map(([id, secret]) => `@{ id = '${id}'; secret = '${secret}' }`).join(", ")})`,
    "foreach ($item in $entries) {",
    "  $target = \"api_key/$($item.id).$Service\"",
    "  if ($Action -eq 'clean') {",
    "    if (-not [ProbeCred]::CredDeleteW($target, 1, 0)) {",
    "      $err = [Runtime.InteropServices.Marshal]::GetLastWin32Error()",
    "    if ($err -ne 1168) { throw \"CredDeleteW failed for $($item.id): $err\" }",
    "    }",
    "    $existing = [IntPtr]::Zero",
    "    if ([ProbeCred]::CredReadW($target, 1, 0, [ref]$existing)) {",
    "      [ProbeCred]::CredFree($existing)",
    "      throw \"Credential still exists for $($item.id)\"",
    "    }",
    "    $err = [Runtime.InteropServices.Marshal]::GetLastWin32Error()",
    "    if ($err -ne 1168) { throw \"CredReadW failed for $($item.id): $err\" }",
    "    continue",
    "  }",
    "  $bytes = [Text.Encoding]::Unicode.GetBytes($item.secret)",
    "  $ptr = [Runtime.InteropServices.Marshal]::AllocHGlobal($bytes.Length)",
    "  [Runtime.InteropServices.Marshal]::Copy($bytes, 0, $ptr, $bytes.Length)",
    "  $cred = New-Object ProbeCred+CREDENTIAL",
    "  $cred.Type = 1; $cred.Persist = 3; $cred.CredentialBlobSize = [uint32]$bytes.Length; $cred.CredentialBlob = $ptr",
    "  $cred.TargetName = [Runtime.InteropServices.Marshal]::StringToCoTaskMemUni($target)",
    "  $cred.UserName = [Runtime.InteropServices.Marshal]::StringToCoTaskMemUni(\"api_key/$($item.id)\")",
    "  $ok = [ProbeCred]::CredWriteW([ref]$cred, 0)",
    "  [Runtime.InteropServices.Marshal]::FreeHGlobal($ptr)",
    "  [Runtime.InteropServices.Marshal]::FreeCoTaskMem($cred.TargetName)",
    "  [Runtime.InteropServices.Marshal]::FreeCoTaskMem($cred.UserName)",
    "  if (-not $ok) { throw \"CredWriteW failed for $($item.id)\" }",
    "}",
    "if ($Action -eq 'clean') { Write-Host 'credentials-cleared' }",
  ];
  writeFileSync(ps1, `${lines.join("\r\n")}\r\n`, "ascii");
  must("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ps1, "-Action", action, "-Service", service]);
}

function stopOwnedProcesses() {
  mkdirSync(work, { recursive: true });
  const ps1 = join(work, "stop-owned-processes.ps1");
  writeFileSync(ps1, renderStopOwnedProcessesScript(work), "ascii");
  must("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ps1]);
}

function removeWorkOnce() {
  if (process.platform !== "win32") {
    rmSync(work, { recursive: true, force: true });
    return;
  }
  const escapedWork = work.replaceAll("'", "''");
  const result = spawnSync(
    "powershell",
    ["-NoProfile", "-Command", `$ErrorActionPreference = 'Stop'; Remove-Item -LiteralPath '${escapedWork}' -Recurse -Force`],
    { cwd: root, env, encoding: "utf8" },
  );
  if (result.status !== 0) {
    throw new Error(result.stderr.trim() || result.error?.message || `Remove-Item 退出 ${result.status}`);
  }
}

function removeWorkWithRetry() {
  const sleeper = new Int32Array(new SharedArrayBuffer(4));
  let lastError;
  for (let attempt = 0; attempt <= 120; attempt += 1) {
    try {
      removeWorkOnce();
      return attempt;
    } catch (error) {
      lastError = error;
      if (attempt === 0) console.log(`等待本轮目录解除占用：${work}`);
      Atomics.wait(sleeper, 0, 0, 500);
    }
  }
  throw lastError;
}

function cleanupRound() {
  const errors = [];
  try { stopOwnedProcesses(); } catch (error) { errors.push(`停止本轮进程失败：${error.message}`); }
  try { seedCredentials("clean"); } catch (error) { errors.push(`清理本轮凭据失败：${error.message}`); }
  try {
    const retries = removeWorkWithRetry();
    if (retries > 0) console.log(`本轮目录在 ${retries} 次重试后删除`);
  } catch (error) {
    errors.push(`删除本轮临时目录失败：${error.message}`);
  }
  if (existsSync(work)) errors.push(`本轮临时目录仍存在：${work}`);
  if (errors.length > 0) throw new Error(errors.join("\n"));
  console.log(`✓ 本轮凭据槽位已清除，临时目录已删除：${work}`);
}

function runWebviewProbe(scenario, sample) {
  console.log(`\n=== [1/3] 真实 WebView2 设置入口探针：${scenario} ===`);
  const evidence = join(sample.dir, `webview-${scenario}.txt`);
  const cargoArgs = [
    "test", "--release", "--locked", "--offline",
    "--features", "tauri/custom-protocol native-probe",
    "--bin", "kimicodebar", "commands::native_probe_tests", "--", "--nocapture", "--test-threads=1",
  ];
  const probeEnv = {
    KIMICODEBAR_CONFIG_DIR: sample.config,
    KIMICODEBAR_KEYRING_SERVICE: service,
    KIMICODEBAR_WSL_ROOT: join(sample.dir, "wsl"),
    USERPROFILE: sample.home,
    HOME: sample.home,
    APPDATA: join(sample.dir, "appdata"),
    WEBVIEW2_USER_DATA_FOLDER: join(sample.dir, "webview"),
    HTTP_PROXY: "http://127.0.0.1:9",
    HTTPS_PROXY: "http://127.0.0.1:9",
    ALL_PROXY: "http://127.0.0.1:9",
    KCB_PROBE_SCENARIO: scenario,
    KCB_PROBE_OUT: evidence,
  };
  if (expectWrong && scenario === "partial") probeEnv.KCB_PROBE_WRONG_EXPECT = "1";
  const r = spawnSync("cargo", cargoArgs, {
    cwd: join(root, "src-tauri"),
    env: { ...env, ...probeEnv },
    encoding: "utf8",
  });
  const out = `${r.stdout ?? ""}${r.stderr ?? ""}`;
  process.stdout.write(out);
  if (expectWrong && scenario === "partial") {
    const expectedAssertion = r.status === 101
      && out.includes("缺未归属下界 ≥999")
      && /test result: FAILED\. 0 passed; 1 failed/.test(out);
    if (!expectedAssertion) {
      throw new Error(`负向验证未命中指定 ≥999 断言（实际退出 ${r.status}）；保留上方原始输出`);
    }
    const error = new Error("故意错期望已命中 ≥999 断言，WebView2 探针退出 101");
    error.expectedWrongAssertion = true;
    throw error;
  }
  if (r.status !== 0 || !/1 passed; 0 failed/.test(out)) {
    throw new Error(`WebView2 探针 ${scenario} 未真实通过（退出 ${r.status}，禁止 0 tests 假绿）`);
  }
  stopOwnedProcesses();
  console.log(`✓ ${scenario} 探针退出 0（1 passed），证据：${evidence}`);
  console.log(readFileSync(evidence, "utf8"));
}

function launchExe(exePath, sample, waitSecs = 4) {
  const ps1 = join(work, `launch-${sample.dir.split(/[\\/]/).pop()}.ps1`);
  writeFileSync(
    ps1,
    [
      `$env:KIMICODEBAR_CONFIG_DIR = '${sample.config}'`,
      `$env:KIMICODEBAR_KEYRING_SERVICE = '${service}'`,
      `$env:KIMICODEBAR_WSL_ROOT = '${join(sample.dir, "wsl")}'`,
      `$env:USERPROFILE = '${sample.home}'`,
      `$env:HOME = '${sample.home}'`,
      `$env:APPDATA = '${join(sample.dir, "appdata")}'`,
      `$env:WEBVIEW2_USER_DATA_FOLDER = '${join(sample.dir, "webview")}'`,
      "$env:HTTP_PROXY = 'http://127.0.0.1:9'",
      "$env:HTTPS_PROXY = 'http://127.0.0.1:9'",
      "$env:ALL_PROXY = 'http://127.0.0.1:9'",
      "$env:RUST_LOG = 'info'",
      `$p = Start-Process -WindowStyle Hidden -FilePath '${exePath}' -WorkingDirectory '${sample.dir}' -PassThru`,
      `Start-Sleep -Seconds ${waitSecs}`,
      "if ($p.HasExited) { throw \"隔离 EXE 提前退出：$($p.ExitCode)\" }",
      "Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue",
      "Wait-Process -Id $p.Id -Timeout 10 -ErrorAction SilentlyContinue",
      "Write-Host \"exe pid=$($p.Id) ran ${waitSecs}s\"",
    ].join("\r\n"),
    "ascii",
  );
  must("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", ps1]);
  stopOwnedProcesses();
}

function readScan(config) {
  return JSON.parse(readFileSync(join(config, "scan-state.json"), "utf8"));
}

function bucketTokens(state, id) {
  return Object.values(state.buckets[id]?.by_date ?? {}).reduce((a, b) => a + b, 0);
}

function runExeUpgradeChecks() {
  console.log("\n=== [2/3] 构建独立 identifier 隔离 EXE ===");
  const tauriOverride = join(work, "tauri.probe.json");
  writeJson(tauriOverride, { identifier: "com.kimicodebar.win.phase2probe" });
  const cargoTarget = join(work, "cargo-target");
  must(
    "npx",
    ["tauri", "build", "--no-bundle", "-c", tauriOverride, "--", "--offline"],
    { env: { CARGO_TARGET_DIR: cargoTarget } },
  );
  const exePath = join(cargoTarget, "release/kimicodebar.exe");
  const exeHash = sha256File(exePath);
  console.log(`隔离 EXE：${exePath}\nSHA256：${exeHash}`);

  console.log("\n=== [3/3] 真实 EXE 跨轮双账号与 v1.12.0 重启核对 ===");
  const ts = yesterdayMs();
  const run1 = prepareConfig("exe-run1", { addSecondAccount: true });
  writeHome(run1.home, ".kimi-code", "sk-kimi-probe-account1", [usageLine(100, ts), usageLine(100, ts)]);
  launchExe(exePath, run1);
  let state = readScan(run1.config);
  if (bucketTokens(state, KIMI_A) !== 200 || bucketTokens(state, KIMI_B) !== 0) {
    throw new Error(`第 1 轮计数错误：A=${bucketTokens(state, KIMI_A)} B=${bucketTokens(state, KIMI_B)}`);
  }
  console.log("✓ 第 1 轮：A=200、B=0");

  writeHome(run1.home, ".kimi-code-b", "sk-kimi-probe-account2", [usageLine(100, ts), usageLine(100, ts)]);
  launchExe(exePath, run1);
  state = readScan(run1.config);
  if (bucketTokens(state, KIMI_A) !== 200 || bucketTokens(state, KIMI_B) !== 200 || bucketTokens(state, "unassigned") !== 0) {
    throw new Error(`第 2 轮计数错误：A=${bucketTokens(state, KIMI_A)} B=${bucketTokens(state, KIMI_B)}`);
  }
  console.log("✓ 第 2 轮（新增独立 B）：A=200、B=200、合计 400、未归属 0");

  launchExe(exePath, run1);
  state = readScan(run1.config);
  const settings1 = JSON.parse(readFileSync(join(run1.config, "settings.json"), "utf8"));
  const order = settings1.accounts.map((a) => a.id);
  if (JSON.stringify(order) !== JSON.stringify(ACCOUNT_ORDER)) throw new Error("重启后账号顺序变化");
  if (bucketTokens(state, KIMI_A) !== 200 || bucketTokens(state, KIMI_B) !== 200 || state.version !== 17) {
    throw new Error("重启后重复计数或账本版本不对");
  }
  console.log(`✓ 第 3 轮（重启）：A=200、B=200、合计 400、未归属 0、STATE_VERSION=${state.version}、账号顺序保留`);

  const countHistory = () => {
    const db = new DatabaseSync(join(run1.config, "scan-state.history.sqlite"), { readOnly: true });
    try {
      const rows = db.prepare("SELECT account,SUM(tokens) AS tokens, COUNT(*) AS calls FROM usage GROUP BY account ORDER BY account").all();
      if (rows.length !== 2 || rows.some((row) => row.tokens !== 200 || row.calls !== 2)) throw new Error("SQLite 双账号金额或明细数不一致");
    } finally { db.close(); }
  };
  countHistory();
  {
    const db = new DatabaseSync(join(run1.config, "scan-state.history.sqlite"));
    try { db.exec("DROP TABLE pair_span; PRAGMA user_version=6;"); }
    finally { db.close(); }
    const oldState = readScan(run1.config);
    oldState.version = 16;
    writeJson(join(run1.config, "scan-state.json"), oldState);
    launchExe(exePath, run1);
    countHistory();
    const rebuiltDb = new DatabaseSync(join(run1.config, "scan-state.history.sqlite"), { readOnly: true });
    try {
      if (rebuiltDb.prepare("PRAGMA user_version").get().user_version !== 7 || readScan(run1.config).version !== 17) {
        throw new Error("Persisted v16 history did not migrate");
      }
    } finally { rebuiltDb.close(); }
    console.log("Persisted v16 history migrated to SQLite schema 7 and scan state 17");
  }
  const paths = [".kimi-code", ".kimi-code-b"].map((home) => join(run1.home, home, "sessions/wd_x/session_y/agents/main/wire.jsonl"));
  const original = paths.map((path) => readFileSync(path));
  paths.forEach((path) => rmSync(path));
  rmSync(join(run1.config, "scan-state.json"));
  launchExe(exePath, run1);
  countHistory();
  const rebuilt = readScan(run1.config);
  if (bucketTokens(rebuilt, KIMI_A) !== 200 || bucketTokens(rebuilt, KIMI_B) !== 200) throw new Error("清除日志和缓存后历史余额丢失");
  paths.forEach((path, i) => writeFileSync(path, original[i]));
  launchExe(exePath, run1);
  countHistory();
  console.log("✓ 真实 EXE 清日志/清缓存重启与恢复重放均保留 4 笔 400 Token");

  const run2 = prepareConfig("exe-run2", { addSecondAccount: false, keepFixtureTimestamps: true });
  cpSync(join(fixture, `credentials-${OAUTH}.plaintext.json`), join(run2.config, `credentials-${OAUTH}.json`));
  launchExe(exePath, run2);
  const settings2 = JSON.parse(readFileSync(join(run2.config, "settings.json"), "utf8"));
  if (settings2.accounts.length !== 5 || settings2.accounts[0].id !== OAUTH) throw new Error("v1.12.0 账号列表变化");
  for (const id of [KIMI_A, OAUTH, DEEPSEEK, GLM]) {
    const cache = JSON.parse(readFileSync(join(run2.config, `cache-${id}.json`), "utf8"));
    if (cache.fetched_at !== 1785124800) throw new Error(`v1.12.0 缓存时间被改动：${id}`);
  }
  const legacy = JSON.parse(readFileSync(join(run2.config, `cache-${LEGACY}.json`), "utf8"));
  if (legacy.monthly_expired !== true) throw new Error("v1.12.0 月度过期标记丢失");
  const oauthBytes = readFileSync(join(run2.config, `credentials-${OAUTH}.json`));
  let plainJson = true;
  try { JSON.parse(oauthBytes.toString("utf8")); } catch { plainJson = false; }
  if (plainJson) throw new Error("OAuth 明文未升级为 DPAPI 密文");
  if (readScan(run2.config).version !== 17) throw new Error("v1.12.0 v6 账本未升级到 v17");
  console.log(`✓ v1.12.0 重启：5 账号顺序与缓存/过期标记保留、v6→v17、OAuth 明文升级为 ${oauthBytes.length} 字节 DPAPI 密文`);

  return { exePath, exeHash };
}

let standardBefore;
let summary;
let failure = null;
try {
  standardBefore = snapshotStandardArtifacts();
  mkdirSync(env.TEMP, { recursive: true });
  seedCredentials("seed");
  must("npm", ["run", "build"]);
  const partial = prepareConfig("webview-partial", {
    extraDirs: [join(work, "webview-partial/missing-share")],
  });
  const ts = yesterdayMs();
  writeHome(partial.home, ".kimi-code", "sk-kimi-probe-account1", [usageLine(600, ts), usageLine(400, ts)]);
  writeHome(partial.home, ".kimi-code-secondary", "sk-kimi-probe-unknown", [
    usageLine(1000, ts),
    '{"type":"usage.record","model":"kimi-code/k3"}',
    "not-json",
  ]);

  const zero = prepareConfig("webview-zero", { staleLegacy: false });
  writeHome(zero.home, ".kimi-code", "sk-kimi-probe-account1", [usageLine(100, ts), usageLine(100, ts)]);

  runWebviewProbe("measured-zero", zero);
  runWebviewProbe("partial", partial);
  summary = runExeUpgradeChecks();
} catch (error) {
  failure = error;
}

let cleanupFailure = null;
let artifactFailure = null;
try { cleanupRound(); } catch (error) { cleanupFailure = error; }
if (standardBefore) {
  try { assertStandardArtifactsUnchanged(standardBefore); } catch (error) { artifactFailure = error; }
}

if (failure?.expectedWrongAssertion && !cleanupFailure && !artifactFailure) {
  console.log("✓ 负向验收：指定 ≥999 断言触发，清理与标准产物核对完成，退出 101。");
  process.exitCode = 101;
} else if (!failure && !cleanupFailure && !artifactFailure) {
  console.log(`隔离 EXE SHA256：${summary.exeHash}`);
  console.log("\n全部原生验收通过；清理与标准产物核对完成，退出 0。");
  process.exitCode = 0;
} else {
  if (failure) console.error(`原生验收失败：${failure.stack ?? failure}`);
  if (cleanupFailure) console.error(`原生验收清理失败：${cleanupFailure.stack ?? cleanupFailure}`);
  if (artifactFailure) console.error(`原生验收产物核对失败：${artifactFailure.stack ?? artifactFailure}`);
  process.exitCode = 1;
}
