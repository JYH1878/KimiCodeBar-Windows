import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { load } from "js-yaml";
import { JSDOM } from "jsdom";
import { bump, checkVersions, root, versions } from "./bump-version.mjs";

test("package, npm lock (both entries), Tauri, Cargo and release tag agree", () => {
  checkVersions(versions(), process.env.RELEASE_TAG);
  assert.throws(() => checkVersions(versions(), "vwrong"), /expected tag/);
});

test("bump only changes project versions, including on CRLF checkouts", t => {
  const dir = mkdtempSync(join(root, ".tmp_version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(join(dir, "src-tauri"));
  const original = versions();
  for (const [name, { text }] of original) writeFileSync(join(dir, name), text);
  const previous = original.get("package.json").fields[0];
  assert.throws(() => bump("01.2.3", dir));
  bump("42.12.3", dir);
  checkVersions(versions(dir), "v42.12.3");
  bump(previous, dir);
  for (const [name, { text }] of versions(dir)) assert.equal(text, original.get(name).text, name);
});

test("workflow actions are pinned and both release uploads stay draft", () => {
  const workflows = join(root, ".github/workflows");
  const files = readdirSync(workflows).filter(name => /\.ya?ml$/.test(name));
  assert.ok(files.includes("release.yml"));
  for (const file of files) {
    const workflow = load(readFileSync(join(workflows, file), "utf8"));
    const jobs = Object.values(workflow.jobs);
    const steps = jobs.flatMap(job => job.steps ?? []);
    for (const { uses } of [...jobs, ...steps]) {
      if (uses && !uses.startsWith("./")) assert.match(uses, /@[a-f0-9]{40}$/i, file + " " + uses);
    }
    if (file === "release.yml") {
      for (const [action, flag] of [["tauri-apps/tauri-action", "releaseDraft"], ["softprops/action-gh-release", "draft"]]) {
        const uploads = steps.filter(step => step.uses?.startsWith(action + "@"));
        assert.ok(uploads.length, action);
        for (const upload of uploads) {
          assert.equal(upload.with?.[flag], true, action + " " + flag);
          if (flag === "releaseDraft") assert.equal(upload.with.tagName, "v__VERSION__");
        }
      }
    }
  }
});

test("Windows icon contains a 256 by 256 image", () => {
  const ico = readFileSync(join(root, "src-tauri/icons/icon.ico"));
  assert.equal(ico.readUInt16LE(2), 1);
  const entries = Array.from({ length: ico.readUInt16LE(4) }, (_, i) => 6 + i * 16);
  // ICO represents 256 as zero in both dimension bytes.
  assert.ok(entries.some(pos => ico[pos] === 0 && ico[pos + 1] === 0 &&
    ico.readUInt32LE(pos + 8) > 0 &&
    ico.readUInt32LE(pos + 12) + ico.readUInt32LE(pos + 8) <= ico.length));
});

test("external site scripts and styles use pinned versions and SRI", () => {
  const dom = new JSDOM(readFileSync(join(root, "docs/index.html"), "utf8"));
  for (const el of dom.window.document.querySelectorAll("script[src],link[rel~=stylesheet][href]")) {
    const url = el.getAttribute("src") ?? el.getAttribute("href");
    if (!/^(?:https?:)?\/\//i.test(url)) continue;
    assert.match(url, /^https:\/\/.*@\d+\.\d+\.\d+\//);
    assert.match(el.integrity || el.getAttribute("integrity") || "", /^sha(256|384|512)-[A-Za-z0-9+/]+=*$/);
    assert.equal(el.getAttribute("crossorigin"), "anonymous");
  }
  dom.window.close();
});
