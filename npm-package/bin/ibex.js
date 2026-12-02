#!/usr/bin/env node
/*
 * `ibex` launcher (also powers `goat`).
 * Resolution order:
 *   1. Prebuilt native binary in bin/ibex(.exe) or bin/goat(.exe)
 *   2. Local Rust release binary if built (rust/target/release/ibex)
 *   3. Local Bun/TypeScript source entrypoint (when installed via git+https://...)
 *   4. On-demand download from GitHub releases (unless IBEX_NO_DOWNLOAD=1 / GOATCODE_NO_DOWNLOAD=1)
 */
"use strict";

const { spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");
const { install, targetPath, fallbackTargetPath } = require("../scripts/install-binary.js");

function execPass(cmd, args) {
  const r = spawnSync(cmd, args, { stdio: "inherit", windowsHide: true });
  if (r.error) return null;
  return r.status === null ? 1 : r.status;
}

function findExisting() {
  const rootDir = path.join(__dirname, "..", "..");
  const exe = process.platform === "win32" ? ".exe" : "";
  const candidates = [
    targetPath(),
    fallbackTargetPath(),
    path.join(rootDir, "target", "release", `ibex${exe}`),
    path.join(rootDir, "rust", "target", "release", `ibex${exe}`),
  ];
  for (const c of candidates) {
    if (c && fs.existsSync(c)) return c;
  }
  return null;
}

function tryBunSource() {
  const rootEntry = path.join(__dirname, "..", "..", "src", "index.ts");
  if (!fs.existsSync(rootEntry)) return null;
  const bunCheck = spawnSync("bun", ["--version"], { stdio: "ignore", windowsHide: true });
  if (bunCheck.status === 0) {
    return execPass("bun", ["run", rootEntry, ...process.argv.slice(2)]);
  }
  return null;
}

function main(allowDownload) {
  const existing = findExisting();
  if (existing) {
    const status = execPass(existing, process.argv.slice(2));
    if (status !== null) process.exit(status);
  }

  const bunStatus = tryBunSource();
  if (bunStatus !== null) process.exit(bunStatus);

  if (!allowDownload) {
    console.error("[ibex] binary missing and downloads disabled — see https://github.com/Arhan-w/ibex#install");
    process.exit(1);
  }

  process.stderr.write("[ibex] first run: fetching prebuilt binary...\n");
  install((err) => {
    if (err) {
      console.error(`[ibex] download failed: ${err.message}`);
      console.error("[ibex] install from source: curl -fsSL https://raw.githubusercontent.com/Arhan-w/ibex/main/install.sh | bash");
      process.exit(1);
    }
    const bin = findExisting();
    if (!bin) process.exit(1);
    const status = execPass(bin, process.argv.slice(2));
    process.exit(status === null ? 1 : status);
  });
}

const noDl = process.env.IBEX_NO_DOWNLOAD || process.env.GOATCODE_NO_DOWNLOAD;
main(!noDl);
