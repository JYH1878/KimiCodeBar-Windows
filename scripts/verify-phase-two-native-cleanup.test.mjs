#!/usr/bin/env node
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { renderStopOwnedProcessesScript } from "./phase-two-native-cleanup.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const temp = join(root, `target/tmp-test/phase2-cleanup-mock-${process.pid}`);
mkdirSync(temp, { recursive: true });

function runCleanup(name, work, processes, queryError = false) {
  const dir = join(temp, name);
  mkdirSync(dir, { recursive: true });
  const cleanupScript = join(dir, "stop-owned-processes.ps1");
  const processesJson = join(dir, "processes.json");
  const stopLog = join(dir, "stopped-pids.txt");
  const wrapper = join(dir, "mock-process-driver.ps1");
  writeFileSync(cleanupScript, renderStopOwnedProcessesScript(work), "ascii");
  writeFileSync(processesJson, JSON.stringify(processes), "utf8");
  writeFileSync(
    wrapper,
    [
      "param([string]$CleanupScript, [string]$ProcessesJson, [string]$StopLog, [switch]$QueryError)",
      "$ErrorActionPreference = 'Continue'",
      "$script:MockProcesses = Get-Content -LiteralPath $ProcessesJson -Raw | ConvertFrom-Json",
      "$script:QueryError = [bool]$QueryError",
      "Write-Host \"mock-process-count=$($script:MockProcesses.Count)\"",
      "function Get-CimInstance {",
      "  [CmdletBinding()] param([Parameter(Position = 0)][string]$ClassName)",
      "  if ($script:QueryError) { Write-Error 'simulated Get-CimInstance failure'; return }",
      "  @($script:MockProcesses)",
      "}",
      "function Stop-Process {",
      "  [CmdletBinding()] param([Parameter(Mandatory = $true)][int]$Id, [switch]$Force)",
      "  Add-Content -LiteralPath $StopLog -Value $Id -Encoding Ascii",
      "  $script:MockProcesses = @($script:MockProcesses | Where-Object { $_.ProcessId -ne $Id })",
      "}",
      ". $CleanupScript",
      "",
    ].join("\r\n"),
    "ascii",
  );
  const args = [
    "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", wrapper,
    "-CleanupScript", cleanupScript, "-ProcessesJson", processesJson, "-StopLog", stopLog,
  ];
  if (queryError) args.push("-QueryError");
  const result = spawnSync("powershell", args, { cwd: root, encoding: "utf8" });
  if (result.error) throw result.error;
  const stops = existsSync(stopLog)
    ? readFileSync(stopLog, "utf8").split(/\r?\n/).filter(Boolean).map(Number)
    : [];
  return { status: result.status ?? 1, stops, stdout: result.stdout, stderr: result.stderr };
}

function webview(pid, userDataDir) {
  return {
    Name: "msedgewebview2.exe",
    ProcessId: pid,
    CommandLine: `msedgewebview2.exe --user-data-dir="${userDataDir}" --type=browser`,
    ExecutablePath: "C:/Program Files (x86)/Microsoft/EdgeWebView/Application/msedgewebview2.exe",
  };
}

let failures = 0;
function check(name, body) {
  try {
    body();
    console.log(`PASS ${name}`);
  } catch (error) {
    failures += 1;
    console.error(`FAIL ${name}: ${error.message}`);
  }
}

try {
  check("ownership uses a complete path boundary and process identity", () => {
    const work = join(temp, "phase2-native-probe-4000");
    const result = runCleanup("prefix", work, [
      webview(1111, join(work, "webview-zero/EBWebView")),
      webview(2222, join(`${work}0`, "webview-zero/EBWebView")),
    ]);
    console.log(`ownership-prefix exit=${result.status} stops=${JSON.stringify(result.stops)}`);
    if (result.stdout) process.stdout.write(result.stdout);
    if (result.stderr) process.stderr.write(result.stderr);
    assert.equal(result.status, 0);
    assert.deepEqual(result.stops, [1111], "phase2-native-probe-40000 is another run");

    const upperWork = work.toUpperCase();
    const production = webview(5555, "D:/SoftWares/KimiCodeBar/WebView2");
    const ownExe = {
      Name: "kimicodebar.exe",
      ProcessId: 6666,
      CommandLine: `"${join(work, "cargo-target/release/kimicodebar.exe")}"`,
      ExecutablePath: join(work, "cargo-target/release/kimicodebar.exe"),
    };
    const otherExe = { ...ownExe, ProcessId: 7777, CommandLine: `"${join(`${work}0`, "kimicodebar.exe")}"`, ExecutablePath: join(`${work}0`, "kimicodebar.exe") };
    const variants = runCleanup("variants", work, [
      webview(3333, join(work, "exe-run1/webview")),
      webview(4444, join(upperWork, "webview-partial/EBWebView")),
      production,
      ownExe,
      otherExe,
    ]);
    console.log(`ownership-variants exit=${variants.status} stops=${JSON.stringify(variants.stops)}`);
    assert.equal(variants.status, 0);
    assert.deepEqual(variants.stops, [3333, 4444, 6666], "quoted, case-variant and own EXE paths only");
  });

  check("process query errors propagate without requesting stops", () => {
    const work = join(temp, "phase2-native-probe-4000");
    const result = runCleanup("query-error", work, [webview(1111, join(work, "webview"))], true);
    console.log(`query-error exit=${result.status} stops=${JSON.stringify(result.stops)}`);
    if (result.stdout) process.stdout.write(result.stdout);
    if (result.stderr) process.stderr.write(result.stderr);
    assert.notEqual(result.status, 0, "Get-CimInstance non-terminating error must fail cleanup");
    assert.deepEqual(result.stops, [], "query failure must not stop any PID");
  });
} finally {
  rmSync(temp, { recursive: true, force: true });
}

if (failures > 0) {
  console.error(`${failures} cleanup regression(s) failed`);
  process.exitCode = 1;
} else {
  console.log("2 cleanup regressions passed; all Stop-Process calls were mocked");
}
