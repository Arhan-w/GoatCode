#!/usr/bin/env node
/*
 * Ibex binary installer (runs as npm postinstall; also importable by the
 * launcher for self-heal). Downloads the standalone binary for this platform
 * from GitHub releases (`Arhan-w/ibex`, falling back to `Arhan-w/GoatCode`)
 * into bin/ibex(.exe).
 *
 * Skips downloading in local git source checkouts unless IBEX_INSTALL_BINARY=1
 * or GOAT_INSTALL_BINARY=1. Never fails npm install on network hiccups.
 */
"use strict";

const fs = require("fs");
const path = require("path");
const https = require("https");

const REPOS = ["Arhan-w/ibex", "Arhan-w/GoatCode"];
const VERSION = require("../../package.json").version;
const PKG_BIN = path.join(__dirname, "..", "..", "bin");

function platformTriple() {
  const osMap = { darwin: "darwin", linux: "linux", win32: "windows" };
  const archMap = { x64: "x64", arm64: "arm64" };
  const os = osMap[process.platform];
  const arch = archMap[process.arch];
  if (!os || !arch) return null;
  return { os, arch, ext: os === "windows" ? ".exe" : "" };
}

function assetNames() {
  const t = platformTriple();
  if (!t) return [];
  return [
    `ibex-${t.os}-${t.arch}${t.ext}`,
    `goat-${t.os}-${t.arch}${t.ext}`,
    ...(t.os === "windows" ? ["ibex.exe", "goat.exe"] : ["ibex", "goat"]),
  ];
}

function ideArchiveName() {
  const t = platformTriple();
  if (!t) return null;
  return t.os === "windows"
    ? `goat-${t.os}-${t.arch}-ide.zip`
    : `goat-${t.os}-${t.arch}-ide.tar.gz`;
}

function ideVendorPath() {
  const base =
    process.env.IBEX_HOME ||
    process.env.GOATCODE_HOME ||
    path.join(process.env.USERPROFILE || process.env.HOME || ".", ".ibex");
  return path.join(base, "ide-vendor");
}

function targetPath() {
  return path.join(PKG_BIN, process.platform === "win32" ? "ibex.exe" : "ibex");
}

function fallbackTargetPath() {
  return path.join(PKG_BIN, process.platform === "win32" ? "goat.exe" : "goat");
}

function get(url, redirects, file, done) {
  https.get(url, { headers: { "User-Agent": "ibex-npm" } }, (res) => {
    if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location && redirects > 0) {
      res.resume();
      return get(new URL(res.headers.location, url).toString(), redirects - 1, file, done);
    }
    if (res.statusCode !== 200) {
      res.resume();
      return done(new Error(`HTTP ${res.statusCode}`));
    }
    const out = fs.createWriteStream(file);
    res.pipe(out);
    out.on("finish", () => out.close(() => done(null)));
    out.on("error", done);
  }).on("error", done);
}

function install(cb) {
  const names = assetNames();
  if (!names.length) return cb(new Error(`unsupported platform ${process.platform}/${process.arch}`));
  fs.mkdirSync(PKG_BIN, { recursive: true });
  const target = targetPath();
  const part = target + ".download";
  const archive = ideArchiveName();
  const archivePart = path.join(PKG_BIN, (archive || "ide.tar.gz") + ".download");

  const urls = [];
  for (const repo of REPOS) {
    for (const name of names) {
      urls.push(`https://github.com/${repo}/releases/download/v${VERSION}/${name}`);
      urls.push(`https://github.com/${repo}/releases/latest/download/${name}`);
    }
  }

  (function next(i) {
    if (i >= urls.length) return cb(new Error("all download URLs failed"));
    get(urls[i], 5, part, (err) => {
      if (!err) {
        try {
          if (fs.statSync(part).size < 1_000_000) throw new Error("downloaded file too small");
          fs.renameSync(part, target);
          fs.chmodSync(target, 0o755);
          if (archive) {
            get(`https://github.com/${REPOS[0]}/releases/download/v${VERSION}/${archive}`, 3, archivePart, (aerr) => {
              if (!aerr) {
                try {
                  if (fs.statSync(archivePart).size >= 100_000) {
                    const { execFileSync } = require("child_process");
                    const stage = path.join(PKG_BIN, ".ide-stage");
                    fs.rmSync(stage, { recursive: true, force: true });
                    fs.mkdirSync(stage, { recursive: true });
                    if (archive.endsWith(".zip")) {
                      try {
                        execFileSync("tar", ["-xf", archivePart, "-C", stage], { stdio: "ignore" });
                      } catch {
                        execFileSync("powershell", [
                          "-NoProfile", "-NonInteractive", "-Command",
                          `Expand-Archive -LiteralPath '${archivePart}' -DestinationPath '${stage}' -Force`,
                        ], { stdio: "ignore" });
                      }
                    } else {
                      execFileSync("tar", ["-xzf", archivePart, "-C", stage], { stdio: "ignore" });
                    }
                    const src = path.join(stage, "ide-vendor");
                    if (fs.existsSync(src)) {
                      const dest = ideVendorPath();
                      fs.rmSync(dest, { recursive: true, force: true });
                      fs.mkdirSync(path.dirname(dest), { recursive: true });
                      fs.renameSync(src, dest);
                    }
                    fs.rmSync(stage, { recursive: true, force: true });
                  }
                } catch { /* non-fatal */ }
              }
              try { fs.rmSync(archivePart, { force: true }); } catch { /* */ }
              cb(null, target);
            });
          } else {
            cb(null, target);
          }
          return;
        } catch (e) { err = e; }
      }
      try { fs.rmSync(part, { force: true }); } catch { /* */ }
      next(i + 1);
    });
  })(0);
}

if (require.main === module) {
  const isSourceCheckout = fs.existsSync(path.join(__dirname, "..", "..", "src", "index.ts"));
  if (isSourceCheckout && !process.env.IBEX_INSTALL_BINARY && !process.env.GOAT_INSTALL_BINARY) {
    console.log("[ibex] local source checkout detected — skipping release binary download");
    process.exit(0);
  }
  install((err, target) => {
    if (err) {
      console.log(`[ibex] binary download skipped (${err.message}) — will retry or use bun runtime on first run`);
      process.exit(0);
    }
    console.log(`[ibex] installed ${path.basename(target)}`);
  });
}

module.exports = { install, assetNames, ideArchiveName, targetPath, fallbackTargetPath };
