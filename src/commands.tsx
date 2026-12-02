/**
 * Slash commands — Claude Code-style palette.
 * Each command gets a SlashIO context; returns true if handled.
 */
import type { ReactNode } from "react";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { GoatConfig } from "./config.ts";
import { appDir, configPath, saveConfig, splitModel, MODEL_ALIASES } from "./config.ts";
import type { ProviderRegistry } from "./providers.ts";
import { CredentialStore, OAUTH_PROVIDERS, type Credential } from "./providers.ts";
import { Session, listSessions, allSessions, searchSessions } from "./session.ts";
import { cacheSavings, costUsd, fmtUsd } from "./pricing.ts";
import { contextWindow } from "./window.ts";
import { unifiedDiff, diffStats } from "./diff.ts";
import { contentChars, estimateTokens, textOf } from "./llm.ts";
import { loginDevice, loginImport, loginOauth, type LoginIO } from "./oauth.ts";
import { loadPlugins, pluginSkills } from "./plugins/loader.ts";
import type { McpClient } from "./mcp/client.ts";
import type { SkillDef } from "./skills/loader.ts";
import type { CollabSession } from "./collab/client.ts";
import { runCodeSlash } from "./code/slash.ts";
import { installPlugin, listInstalled, removePlugin, updatePlugin, searchPlugins, parseGoatUri, DEFAULT_REGISTRY_URL } from "./plugins/marketplace.ts";
import { resolveRepos } from "./config.ts";
import { ULTRACODE_FANOUT } from "./constants.ts";
import { runDoctor } from "./doctor.ts";

export const SLASH_COMMANDS = [
  "/help", "/model", "/models", "/providers", "/auth", "/logout",
  "/new", "/clear", "/compact", "/sessions", "/resume", "/rename", "/export",
  "/mcp", "/skills", "/plugin", "/cost", "/usage", "/context", "/config",
  "/status", "/memory", "/doctor", "/init", "/review", "/ultraplan", "/undo", "/rewind", "/permissions", "/search", "/tasks", "/quit",
  "/peers", "/handoff", "/share", "/leave", "/index", "/find", "/marketplace",
  "/recover", "/fork", "/diff", "/agents",
];

export interface SlashIO {
  cfg: GoatConfig;
  setCfg(next: GoatConfig | ((c: GoatConfig) => GoatConfig)): void;
  registry: ProviderRegistry;
  session: Session;
  setSession(s: Session): void;
  saveCfg(cfg: GoatConfig): void;
  push(node: ReactNode): void;
  exit(): void;
  mcp: McpClient | null;
  skills: SkillDef[];
  /** Revert the last turn's file mutations; null = no toolkit yet. */
  undoTurn(): number | null;
  /** Rewind transcript + files to the start of turn n (1-based). null = unavailable. */
  rewindTurn(n: number): { files: number; msgs: number } | null;
  /** Tools the user always-allowed for this session (memory only). */
  sessionRules(): string[];
  backgroundTasks(): { id: string; cmd: string; status: string; started: number }[];
  setMode(mode: "default" | "acceptEdits" | "plan" | "bypass"): void;
  runTurn(text: string | import("./llm.ts").ContentPart[]): Promise<void>;
  /** Clear the boot-time auth banner once credentials are set. */
  clearAuthBanner(): void;
  /** Summarize old context with the model; resolves to a status line. */
  compactNow(): Promise<string>;
  /** Re-scan plugin dirs; returns total active skills+commands. */
  reloadPlugins(): number;
  /** Every file mutation captured this session (for /diff); empty = none. */
  sessionSnaps(): Array<{ path: string; before: string; after: string }>;
  /** Custom subagent definitions (for /agents). */
  customAgents(): Array<{ name: string; description: string; tools?: string[] }>;
  /** Active collab session (Pillar B). */
  collab?: CollabSession | null;
}

export async function runSlash(line: string, io: SlashIO): Promise<boolean> {
  const parts = line.trim().split(/\s+/);
  const cmd = parts[0];
  const rest = parts.slice(1);
  const arg = rest[0] ?? "";

  switch (cmd) {
    case "/quit":
    case "/exit":
      io.push(<ExitNote />);
      io.exit();
      return true;

    case "/help":
      io.push(<HelpList />);
      return true;

    case "/doctor": {
      const fix = rest.includes("--fix");
      const json = rest.includes("--json");
      const exitCode = await runDoctor(fix, json);
      if (exitCode === 2) {
        io.push(<Text color="#f87171">✗ Some checks failed</Text>);
      } else if (exitCode === 1) {
        io.push(<Text color="#fbbf24">⚠ Some warnings</Text>);
      } else {
        io.push(<Text color="#4ade80">✓ All checks passed</Text>);
      }
      return true;
    }

    case "/model": {
      if (!arg) {
        io.push(<Text>current model: <Text color="#a855f7">{io.cfg.model}</Text></Text>);
        io.push(<Text dimColor color="#7c8390">  aliases: {Object.keys(MODEL_ALIASES).join(" · ")} — e.g. /model sonnet</Text>);
        return true;
      }
      const next = { ...io.cfg, model: arg };
      splitModel(next); // expands aliases too
      io.setCfg(next);
      io.saveCfg(next);
      io.session.model = next.model;
      io.push(<Text color="#4ade80">✓ model → {next.model}</Text>);
      return true;
    }

    case "/models": {
      const p = io.registry.get(io.cfg.provider);
      if (!p) { io.push(<Text color="#f87171">✗ unknown provider</Text>); return true; }
      const live = rest.includes("--live") || rest.includes("fetch");
      let models = p.models;
      if (live) {
        try {
          const cred = io.registry.resolveCredential(p.id);
          const headers: Record<string, string> = {};
          if (cred?.apiKey) {
            if (p.format === "claude") { headers["x-api-key"] = cred.apiKey; headers["anthropic-version"] = "2023-06-01"; }
            else headers["authorization"] = `Bearer ${cred.apiKey}`;
          } else if (cred?.accessToken) {
            headers["authorization"] = `Bearer ${cred.accessToken}`;
          }
          const url = `${p.baseUrl.replace(/\/+$/, "")}/models`;
          const res = await fetch(url, { headers, signal: AbortSignal.timeout(8000) });
          if (res.ok) {
            const body = await res.json() as any;
            const list: string[] = Array.isArray(body?.data)
              ? body.data.map((m: any) => String(m.id ?? m.name ?? "")).filter(Boolean)
              : Array.isArray(body?.models)
                ? body.models.map((m: any) => String(m.name ?? m.id ?? "").replace(/^models\//, "")).filter(Boolean)
                : [];
            if (list.length) models = [...new Set([...list, ...p.models])];
          }
        } catch { /* fall back to catalog */ }
      }
      const shown = models.length ? models : ["(no catalog models — type any model id, or try /models --live)"];
      io.push(
        <Box flexDirection="column">
          {shown.slice(0, 40).map((m) => {
            const full = `${p.id}/${m}`;
            const cur = full === io.cfg.model;
            return <Text key={m}><Text color={cur ? "#4ade80" : undefined}>{cur ? "● " : "  "}</Text>{full}{cur ? <Text dimColor color="#7c8390">  ← current</Text> : null}</Text>;
          })}
          {shown.length > 40 && <Text dimColor color="#7c8390">  … {shown.length - 40} more</Text>}
        </Box>,
      );
      return true;
    }

    case "/providers": {
      const rows = io.registry.listAll();
      let ready = 0;
      for (const p of rows) if (io.registry.resolveCredential(p.id)) ready++;
      io.push(
        <Box flexDirection="column">
          {rows.slice(0, 40).map((p) => {
            const has = io.registry.resolveCredential(p.id);
            return (
              <Text key={p.id}>
                <Text color={has ? "#4ade80" : "#7c8390"}>{has ? "✓" : " "} </Text>
                <Text>{p.id.padEnd(28)}</Text>
                <Text dimColor color="#7c8390"> [{fmtShort(p.format)}] {p.baseUrl.slice(0, 48)}</Text>
              </Text>
            );
          })}
          {rows.length > 40 && <Text dimColor color="#7c8390">  … {rows.length - 40} more</Text>}
        </Box>,
      );
      io.push(<Text dimColor color="#7c8390">  {ready}/{rows.length} configured</Text>);
      if (io.registry.hasGoatedFlash())
        io.push(<Text dimColor color="#a855f7">  ⚡ goated-flash: active (free fallback, no key)</Text>);
      return true;
    }

    case "/auth": {
      if (arg === "--list" || (arg === "" && rest.includes("--list"))) {
        io.push(<Text>OAuth providers (run /auth &lt;id&gt; --oauth):</Text>);
        for (const [k, meta] of Object.entries(OAUTH_PROVIDERS))
          io.push(<Text key={k}><Text color="#a855f7">{k.padEnd(16)}</Text><Text dimColor color="#7c8390">{meta.label}</Text></Text>);
        return true;
      }
      if (!arg) {
        io.push(<Text>usage: /auth &lt;provider&gt; --key &lt;K&gt; | --oauth | --list</Text>);
        io.push(<Text dimColor color="#7c8390">  oauth: {Object.keys(OAUTH_PROVIDERS).join(", ")}</Text>);
        return true;
      }
      const pid = arg;
      if (rest.includes("--key")) {
        const idx = rest.indexOf("--key") + 1;
        const key = rest[idx];
        if (!key) { io.push(<Text color="#f87171">usage: /auth &lt;provider&gt; --key &lt;KEY&gt;</Text>); return true; }
        io.registry.store.put(pid, { kind: "api_key", apiKey: key, expiresAt: 0 });
        io.clearAuthBanner();
        io.push(<Text color="#4ade80">✓ stored key for {pid}</Text>);
        return true;
      }
      if (rest.includes("--oauth")) {
        void oauthLogin(pid, io);
        return true;
      }
      io.push(<Text>usage: /auth &lt;provider&gt; --key &lt;K&gt; | --oauth</Text>);
      return true;
    }

    case "/logout": {
      if (arg && io.registry.store.remove(arg))
        io.push(<Text color="#4ade80">✓ credentials cleared for {arg}</Text>);
      else io.push(<Text>usage: /logout &lt;provider&gt;</Text>);
      return true;
    }

    case "/new": {
      io.session.save();
      const s = Session.new(process.cwd(), io.cfg.model);
      io.setSession(s);
      io.push(<Text color="#4ade80">✓ new session</Text>);
      return true;
    }

    case "/clear": {
      io.session.messages = [];
      io.session.compactedFrom = 0;
      io.push(<Text color="#4ade80">✓ context cleared</Text>);
      return true;
    }

    case "/compact": {
      const msgs = io.session.messages;
      if (msgs.length <= 12) {
        io.push(<Text dimColor color="#7c8390">  nothing to compact yet — context is still small</Text>);
        return true;
      }
      io.push(<Text dimColor color="#7c8390">  ✻ summarizing context…</Text>);
      void io.compactNow().then((status) => io.push(<Text color="#4ade80">✓ {status}</Text>));
      return true;
    }

    case "/sessions": {
      const rows = listSessions();
      io.push(
        <Box flexDirection="column">
          {rows.slice(0, 20).map((r) => (
            <Text key={r.id}>
              <Text color="#a855f7">{r.id}</Text>  {r.model.padEnd(34)} {r.title.slice(0, 52)}
            </Text>
          ))}
          {rows.length === 0 && <Text dimColor color="#7c8390">  (no saved sessions)</Text>}
        </Box>,
      );
      return true;
    }

    case "/fork": {
      const name = rest.join(" ") || undefined;
      const forked = io.session.fork(name);
      io.setSession(forked);
      io.push(<Text color="#4ade80">✓ forked session → {forked.id}</Text>);
      io.push(<Text dimColor color="#7c8390">  branch: "{forked.title}" · parent: {io.session.subagentForks?.[io.session.subagentForks.length - 1]?.childId ?? "unknown"}</Text>);
      return true;
    }

    case "/search": {
      if (!arg) { io.push(<Text>usage: /search &lt;query&gt;   (then /resume &lt;id&gt; to jump in)</Text>); return true; }
      const hits = searchSessions(arg, 8);
      if (!hits.length) { io.push(<Text dimColor color="#7c8390">  no saved session mentions "{arg}"</Text>); return true; }
      io.push(
        <Box flexDirection="column">
          <Text>  {hits.length} session(s) match "{arg}":</Text>
          {hits.map((h) => (
            <Text key={h.id}>
              <Text color="#a855f7">  /resume {h.id}</Text>
              <Text dimColor color="#7c8390">  · {new Date(h.createdAt * 1000).toISOString().slice(0, 10)} · {h.hits}× · {h.snippet.slice(0, 72)}</Text>
            </Text>
          ))}
        </Box>,
      );
      return true;
    }

    case "/resume": {
      if (!arg) { io.push(<Text>usage: /resume &lt;id&gt;  (see /sessions)</Text>); return true; }
      try {
        const s = Session.loadById(arg);
        io.setSession(s);
        io.push(<Text color="#4ade80">✓ resumed {arg}</Text>);
      } catch {
        io.push(<Text color="#f87171">✗ no such session</Text>);
      }
      return true;
    }

    case "/mcp": {
      if (!io.mcp || io.mcp.servers.size === 0) {
        io.push(<Text dimColor color="#7c8390">  no MCP servers connected — add to .mcp.json or config.json mcpServers</Text>);
        return true;
      }
      io.push(
        <Box flexDirection="column">
          {[...io.mcp.servers.values()].map((e) => (
            <Text key={e.name}>
              <Text color="#4ade80">✓ </Text>{e.name}
              <Text dimColor color="#7c8390">  {e.tools.size} tools</Text>
            </Text>
          ))}
        </Box>,
      );
      return true;
    }

    case "/skills": {
      if (!io.skills.length) {
        io.push(<Text dimColor color="#7c8390">  no skills found — add ~/.goatcode/skills/&lt;name&gt;/SKILL.md</Text>);
        return true;
      }
      io.push(
        <Box flexDirection="column">
          {io.skills.map((sk) => (
            <Text key={sk.name}>
              <Text color="#a855f7">/{sk.name}</Text>
              <Text dimColor color="#7c8390">  {sk.description}</Text>
            </Text>
          ))}
        </Box>,
      );
      return true;
    }

    case "/plugin": {
      if (arg.toLowerCase() === "reload") {
        const n = io.reloadPlugins();
        io.push(<Text color="#4ade80">✓ plugins reloaded — {n} skill/command(s) active</Text>);
        return true;
      }
      const dirs = io.cfg.pluginDirs ?? [];
      if (!dirs.length) {
        io.push(<Text dimColor color="#7c8390">  no plugin dirs — list dirs under "plugins" in config.json (commands/&lt;name&gt;.md + skills/&lt;name&gt;/SKILL.md)</Text>);
        return true;
      }
      const pl = loadPlugins(dirs);
      io.push(
        <Box flexDirection="column">
          {pl.map((p) => {
            const sk = pluginSkills([p]);
            return (
              <Text key={p.dir}>
                <Text color="#4ade80">✓ </Text>{p.manifest.name ?? p.dir}
                <Text dimColor color="#7c8390">  {sk.length} command/skill(s): {sk.map((s) => "/" + s.name).join(" ")}</Text>
              </Text>
            );
          })}
          {pl.length < dirs.length && <Text color="#f87171">  {dirs.length - pl.length} dir(s) not found</Text>}
        </Box>,
      );
      return true;
    }

    case "/cost": {
      const u = io.session.usage;
      const est = io.session.messages.reduce((s, m) => s + estimateTokens(m.content), 0);
      io.push(<Text>  session: {io.session.messages.length} messages · {u.in} in / {u.out} out tokens{u.in ? "" : " (no usage reported yet)"} · est context ~{est} · model {io.cfg.model}</Text>);
      const cost = costUsd(io.cfg.model, u);
      if (cost != null)
        io.push(<Text color="#4ade80">  ≈ {fmtUsd(cost)} this session ({io.cfg.model} rates, live)</Text>);
      else
        io.push(<Text dimColor color="#7c8390">  no price known for {io.cfg.model} — tokens still counted above</Text>);
      if (io.cfg.budgetUsd && io.cfg.budgetUsd > 0) {
        const spent = cost ?? 0;
        const pct = Math.min(100, Math.round((spent / io.cfg.budgetUsd) * 100));
        io.push(<Text color={pct >= 90 ? "#f87171" : pct >= 70 ? "#facc15" : "#7c8390"}>  budget: {fmtUsd(spent)} / {fmtUsd(io.cfg.budgetUsd)} ({pct}%) — the agent stops at 100%</Text>);
      }
      const saved = cacheSavings(io.cfg.model, u);
      if (saved != null)
        io.push(<Text color="#a855f7">  ⚡ prompt cache: {(u.cacheRead ?? 0).toLocaleString()} tok read — saved ~{fmtUsd(saved)}</Text>);
      return true;
    }

    case "/context": {
      const ctx = io.session.context();
      const est = ctx.reduce((s, m) => s + estimateTokens(m.content), 0);
      const imgs = ctx.reduce((s, m) => s + (typeof m.content === "object" ? m.content.filter((p) => p.type === "image").length : 0), 0);
      io.push(<Text>  context window: {ctx.length} messages · ~{est.toLocaleString()} tokens{imgs ? ` · ${imgs} image(s)` : ""} (estimate)</Text>);
      if (io.session.usage.in)
        io.push(<Text dimColor color="#7c8390">  last measured from API: {io.session.usage.in.toLocaleString()} prompt / {io.session.usage.out.toLocaleString()} completion</Text>);
      const win = io.cfg.contextWindow ?? contextWindow(io.cfg.modelId);
      io.push(<Text>  model window: {win.toLocaleString()} tokens · ~{Math.round((est / win) * 100)}% used{io.session.usage.cacheRead ? ` · ${(io.session.usage.cacheRead ?? 0).toLocaleString()} tok served from cache` : ""}</Text>);
      return true;
    }

    case "/config": {
      io.push(<Text>  file:   {configPath()}</Text>);
      io.push(<Text>  model:  {io.cfg.model} · max_tokens {io.cfg.maxTokens} · auto_approve {String(io.cfg.autoApprove)}</Text>);
      io.push(<Text>  edits:  change the JSON directly, or use /model · /auth · /mcp (they save for you)</Text>);
      if (io.registry.hasGoatedFlash())
        io.push(<Text dimColor color="#7c8390">  goated-flash: active — Goated-Flash-Free embedded model, no key needed</Text>);
      return true;
    }

    case "/doctor": {
      io.push(<Text>  ✓ bun {Bun.version}</Text>);
      io.push(<Text>  ✓ {io.registry.listAll().length} providers loaded</Text>);
      const creds = io.registry.listAll().filter((p) => io.registry.resolveCredential(p.id)).length;
      io.push(<Text>  ✓ {creds} providers with credentials</Text>);
      io.push(<Text>  {io.mcp && io.mcp.servers.size ? `✓ ${io.mcp.servers.size} MCP servers` : "· no MCP servers"}</Text>);
      io.push(<Text>  {io.skills.length ? `✓ ${io.skills.length} skills` : "· no skills"}</Text>);
      // live HEAD probe on the active provider (catches dead base URLs)
      const p = io.registry.get(io.cfg.provider);
      if (!p) io.push(<Text color="#f87171">✗ provider '{io.cfg.provider}' not in catalog</Text>);
      else if (!io.registry.resolveCredential(p.id)) io.push(<Text color="#f87171">✗ {p.id}: no credentials — /auth {p.id} --key …</Text>);
      else {
        io.push(<Text dimColor color="#7c8390">  probing {p.baseUrl} …</Text>);
        void probeProvider(p.baseUrl).then((r) =>
          io.push(r.ok
            ? <Text color="#4ade80">✓ {p.id} reachable ({r.ms}ms, HTTP {r.status})</Text>
            : <Text color="#f87171">✗ {p.id} unreachable: {r.error ?? `HTTP ${r.status}`}</Text>),
        );
      }
      return true;
    }

    case "/export": {
      const fmt = ["md", "html"].includes(arg.toLowerCase()) ? arg.toLowerCase() : "md";
      const file = rest.find((r) => !["md", "html"].includes(r.toLowerCase()))
        ?? join(io.session.cwd, `goat-session-${io.session.id}.${fmt}`);
      try {
        writeFileSync(file, renderTranscript(io.session, fmt), "utf8");
        io.push(<Text color="#4ade80">✓ exported {io.session.messages.length} messages → {file}</Text>);
      } catch (e: any) {
        io.push(<Text color="#f87171">✗ export failed: {e?.message ?? e}</Text>);
      }
      return true;
    }

    case "/init": {
      void io.runTurn(
        "Analyze this codebase and create (or rewrite) a GOAT.md file at the project root — the memory file every future GoatCode session loads first.\n\n" +
        "Method: read the build/config files (package.json, pyproject.toml, Cargo.toml, go.mod, Makefile, CI workflows) and the 5-10 most important source files before writing anything. Do not guess.\n\n" +
        "GOAT.md must contain, in this order, terse and factual:\n" +
        "1. one-paragraph project overview (what it is, who uses it)\n" +
        "2. commands — exact invocations for: install, build, run, test (single test too), lint/typecheck\n" +
        "3. architecture — directory layout as a tree with one-line notes, data flow for the core loop\n" +
        "4. conventions actually observed in the code (naming, file layout, error style, comment density) — with one file:line example each\n" +
        "5. gotchas — non-obvious constraints, env vars, flaky spots, anything that would burn a new session\n\n" +
        "Keep it under ~150 lines. Bad GOAT.md is worse than none: every claim must be something you verified by reading a file.",
      );
      return true;
    }

    case "/review": {
      const target = rest.join(" ") || "the current branch changes";
      void io.runTurn(`Review ${target}. Report bugs, security issues, and simplifications — most severe first.`);
      return true;
    }

    case "/ultraplan": {
      const topic = rest.join(" ") || "this project";
      const n = Math.min(ULTRACODE_FANOUT, 8);
      const scouts = [
        `Deep audit of ${topic}: read every source file, list all functions/classes, dependencies, and their coupling. Report in markdown with file:line references.`,
        `Security audit of ${topic}: find injection vectors, hardcoded secrets, privilege escalation paths, SSRF/prototype-polution risks, unsafe eval/exec patterns.`,
        `Performance audit of ${topic}: find O(n²) loops, redundant work, un-indexed lookups, unbounded allocations, missing caches, blocking I/O in hot paths.`,
        `Architecture review of ${topic}: identify circular dependencies, leaky abstractions, god objects, violated boundaries, and single points of failure.`,
        `Testing gaps in ${topic}: find untested edge cases, missing error paths, flaky test assumptions, absent integration coverage, and brittle fixtures.`,
        `DevX and DX friction in ${topic}: find confusing APIs, missing docs, unclear error messages, inconsistent naming, and setup blockers for new contributors.`,
      ];
      const prompt =
        "You are an elite code-review strategist. Decompose the analysis into " + n +
        " independent scouts that explore " + topic + " in parallel, then synthesize a single prioritized plan.\n\n" +
        "SPAWN " + n + " task calls IN ONE MESSAGE. Each task gets one of these roles (pick the best fit each time, rotate):\n" +
        scouts.map((s, i) => (i + 1) + ". " + s).join("\n") +
        "\n\nAfter all scouts return, read every report and produce a single unified plan:\n" +
        "- Critical bugs (must fix now)\n- Security vulnerabilities\n- Performance bottlenecks\n- Architecture debt\n- Testing gaps\n- DX improvements\n- Nice-to-haves\n" +
        "For each item: name, one-line description, file:line location, and suggested fix. Keep the plan under ~200 lines.";
      void io.runTurn(prompt);
      return true;
    }

    case "/rename": {
      const t = rest.join(" ").trim();
      if (!t) { io.push(<Text>usage: /rename &lt;short title&gt;</Text>); return true; }
      io.session.title = t.slice(0, 80);
      io.session.save();
      io.push(<Text color="#4ade80">✓ session renamed → “{io.session.title}”</Text>);
      return true;
    }

    case "/usage": {
      const u = io.session.usage;
      const turns = io.session.messages.filter((m) => m.role === "assistant" && !m.toolCalls?.length).length;
      const chars = io.session.messages.reduce((s, m) => s + contentChars(m.content), 0);
      const avgIn = turns ? Math.round(u.in / turns) : 0;
      io.push(
        <Box flexDirection="column">
          <Text>  tokens: <Text color="#a855f7">{u.in.toLocaleString()}</Text> in · <Text color="#a855f7">{u.out.toLocaleString()}</Text> out · {turns || io.session.messages.length} turns</Text>
          <Text dimColor color="#7c8390">  avg {avgIn.toLocaleString()} in/turn · {io.session.messages.length} messages · ~{Math.round(chars / 4).toLocaleString()} tok in history · compacted: {io.session.compactedFrom > 0 ? `first ${io.session.compactedFrom} msgs folded` : "no"}</Text>
        </Box>,
      );
      if (rest.join(" ").trim() === "all" || rest.join(" ").trim() === "-a") {
        const all = allSessions();
        const byModel = new Map<string, { in: number; out: number; cost: number; n: number }>();
        const byDay = new Map<string, { in: number; out: number; cost: number; n: number }>();
        let tin = 0, tout = 0, tcost = 0, unknownCost = false;
        for (const s of all) {
          const c = costUsd(s.model, s.usage);
          if (c == null) unknownCost = true;
          for (const [key, bucket] of [
            [s.model || "(none)", byModel],
            [new Date(s.createdAt * 1000).toISOString().slice(0, 10), byDay],
          ] as const) {
            const b = bucket.get(key) ?? { in: 0, out: 0, cost: 0, n: 0 };
            b.in += s.usage.in; b.out += s.usage.out; b.cost += c ?? 0; b.n++;
            bucket.set(key, b);
          }
          tin += s.usage.in; tout += s.usage.out; tcost += c ?? 0;
        }
        io.push(
          <Box flexDirection="column" marginTop={1}>
            <Text>  <Text bold color="#a855f7">all time</Text> · {all.length} sessions · {tin.toLocaleString()} in / {tout.toLocaleString()} out tokens · <Text color="#4ade80">{fmtUsd(tcost)}</Text>{unknownCost ? <Text dimColor color="#7c8390"> (some models unpriced)</Text> : null}</Text>
          </Box>,
        );
        const days = [...byDay.entries()].sort((a, b) => b[0].localeCompare(a[0])).slice(0, 7);
        if (days.length) {
          io.push(<Text dimColor color="#7c8390"> </Text>); io.push(<Text dimColor color="#7c8390">  days</Text>);
          for (const [day, b] of days)
            io.push(<Text>    {day}  {String(b.n).padStart(3)} sess  {b.in.toLocaleString().padStart(12)} in  {b.out.toLocaleString().padStart(10)} out  <Text color="#4ade80">{fmtUsd(b.cost)}</Text></Text>);
        }
        const models = [...byModel.entries()].sort((a, b) => (b[1].cost ?? 0) - (a[1].cost ?? 0)).slice(0, 6);
        if (models.length) {
          io.push(<Text dimColor color="#7c8390"> </Text>); io.push(<Text dimColor color="#7c8390">  models</Text>);
          for (const [model, b] of models)
            io.push(<Text>    {model.padEnd(34).slice(0, 34)}  {b.in.toLocaleString().padStart(12)} in  {b.out.toLocaleString().padStart(10)} out  <Text color="#4ade80">{fmtUsd(b.cost)}</Text></Text>);
        }
      } else {
        io.push(<Text dimColor color="#7c8390">  /usage all — cost across every stored session</Text>);
      }
      return true;
    }

    case "/status": {
      const p = io.registry.get(io.cfg.provider);
      const cred = io.registry.resolveCredential(io.cfg.provider);
      io.push(
        <Box flexDirection="column">
          <Text>  model <Text color="#a855f7">{io.cfg.model}</Text>{p ? <Text dimColor color="#7c8390">  [{fmtShort(p.format)}]</Text> : null}</Text>
          <Text>  auth  {cred ? <Text color="#4ade80">✓ {cred.kind === "oauth" ? "oauth token" : "api key"} ({io.cfg.provider})</Text> : <Text color="#f87171">✗ no credentials for {io.cfg.provider} — /auth {io.cfg.provider} --key …</Text>}</Text>
          <Text>  ext   {io.mcp?.servers.size ?? 0} mcp · {io.skills.length} skills · plugins {io.cfg.pluginDirs?.length ?? 0}</Text>
          <Text>  sess  {io.session.id} · “{(io.session.title || "untitled").slice(0, 40)}” · {gitBranch(io.session.cwd)}</Text>
        </Box>,
      );
      return true;
    }

    case "/memory": {
      const files = [join(appDir(), "GOAT.md"), join(io.session.cwd, "GOAT.md")];
      const rows = files
        .filter((f) => existsSync(f))
        .map((f) => ({ f, text: readFileSync(f, "utf8") }));
      if (!rows.length) {
        io.push(<Text dimColor color="#7c8390">  no memory yet — start a line with # or run /init to create GOAT.md</Text>);
        return true;
      }
      io.push(
        <Box flexDirection="column">
          {rows.map(({ f, text }) => (
            <Box key={f} flexDirection="column">
              <Text color="#a855f7">  {f}</Text>
              <Text dimColor color="#7c8390">{text.split("\n").slice(-12).map((l) => "    " + l).join("\n")}</Text>
            </Box>
          ))}
        </Box>,
      );
      return true;
    }

    case "/permissions": {
      const rules = io.sessionRules();
      if (!rules.length) io.push(<Text dimColor color="#7c8390">  no session rules — pick "always allow" on any prompt to add one (memory only, never saved)</Text>);
      else io.push(
        <Box flexDirection="column">
          <Text>  always-allowed this session:</Text>
          {rules.map((r) => <Text key={r} color="#4ade80">    ✓ {r}</Text>)}
        </Box>,
      );
      return true;
    }

    case "/rewind": {
      const marks = io.session.turnMarks;
      if (!marks.length) { io.push(<Text dimColor color="#7c8390">  no rewindable turns yet (marks start with this release)</Text>); return true; }
      const n = parseInt(arg, 10);
      if (Number.isNaN(n)) {
        // picker: last 10 turns with their first user line
        const rows = marks.slice(-10).map((mark, i) => {
          const idx = marks.length - Math.min(10, marks.length) + i;
          const m = io.session.messages[mark];
          const head = (m ? textOf(m.content) : "").replace(/\s+/g, " ").slice(0, 64);
          return { idx, head };
        });
        io.push(
          <Box flexDirection="column">
            <Text>  rewind to which turn? (files + transcript restored)</Text>
            {rows.map((r) => (
              <Text key={r.idx}>
                <Text color="#a855f7">  /rewind {r.idx + 1}</Text>
                <Text dimColor color="#7c8390">  · {r.head || "(image turn)"}</Text>
              </Text>
            ))}
          </Box>,
        );
        return true;
      }
      const res = io.rewindTurn(n);
      if (!res) io.push(<Text color="#f87171">✗ turn {n} not available (1–{marks.length})</Text>);
      else io.push(<Text color="#4ade80">✓ rewound to turn {n} — transcript back to {res.msgs} messages · {res.files} file mutation{res.files === 1 ? "" : "s"} restored</Text>);
      return true;
    }

    case "/undo": {
      const r = io.undoTurn();
      if (r === null) io.push(<Text color="#f87171">✗ no tool kit yet — run a turn first</Text>);
      else if (r === 0) io.push(<Text dimColor color="#7c8390">  nothing to undo from the last turn</Text>);
      else io.push(<Text color="#4ade80">✓ reverted {r} file mutation{r > 1 ? "s" : ""} from the last turn</Text>);
      return true;
    }

    case "/diff": {
      const snaps = io.sessionSnaps();
      if (!snaps.length) { io.push(<Text dimColor color="#7c8390">  no file changes this session yet</Text>); return true; }
      // collapse to the latest state per file, with +additions/-deletions
      const perFile = new Map<string, { before: string; after: string; ops: number }>();
      for (const s of snaps) {
        const cur = perFile.get(s.path);
        if (cur) { cur.after = s.after; cur.ops++; }
        else perFile.set(s.path, { before: s.before, after: s.after, ops: 1 });
      }
      let adds = 0, dels = 0;
      const rows: ReactNode[] = [];
      for (const [path, f] of perFile) {
        const stats = diffStats(unifiedDiff(f.before, f.after, 0));
        adds += stats.added; dels += stats.removed;
        const isNew = f.before === "";
        rows.push(
          <Text key={path}>
            <Text color={isNew ? "#4ade80" : "#a855f7"}>{isNew ? "＋" : "±"}</Text>{" "}
            <Text>{path}</Text>
            <Text color="#4ade80"> +{stats.added}</Text>
            <Text color="#f87171"> -{stats.removed}</Text>
            {f.ops > 1 ? <Text dimColor color="#7c8390">  ({f.ops} edits)</Text> : null}
          </Text>,
        );
      }
      io.push(
        <Box flexDirection="column">
          <Text bold>Session changes — {perFile.size} file{perFile.size === 1 ? "" : "s"}</Text>
          {rows}
          <Text dimColor color="#7c8390">  total: <Text color="#4ade80">+{adds}</Text> / <Text color="#f87171">-{dels}</Text> lines · /undo to revert the last turn</Text>
        </Box>,
      );
      return true;
    }

    case "/agents": {
      const list = io.customAgents();
      if (!list.length) {
        io.push(
          <Box flexDirection="column">
            <Text dimColor color="#7c8390">  no custom subagents</Text>
            <Text dimColor color="#7c8390">  add one: ~/.goatcode/agents/name.md with frontmatter:</Text>
            <Text dimColor color="#7c8390">    ---</Text>
            <Text dimColor color="#7c8390">    description: what this agent is for</Text>
            <Text dimColor color="#7c8390">    tools: read, grep, glob, bash</Text>
            <Text dimColor color="#7c8390">    ---</Text>
            <Text dimColor color="#7c8390">    (markdown body = the agent's system prompt)</Text>
          </Box>,
        );
        return true;
      }
      io.push(
        <Box flexDirection="column">
          <Text bold>Custom subagents — pass as task subagent_type</Text>
          {list.map((a) => (
            <Text key={a.name}>
              <Text color="#a855f7">{a.name.padEnd(16)}</Text>
              <Text dimColor color="#7c8390">  {a.description}{a.tools?.length ? ` · tools: ${a.tools.join(",")}` : " · all tools"}</Text>
            </Text>
          ))}
        </Box>,
      );
      return true;
    }

    case "/tasks": {
      const rows = io.backgroundTasks();
      if (!rows.length) { io.push(<Text dimColor color="#7c8390">  no background tasks</Text>); return true; }
      io.push(
        <Box flexDirection="column">
          {rows.map((t) => (
            <Text key={t.id}>
              <Text color="#a855f7">{t.id.padEnd(24)}</Text>
              <Text color={t.status === "running" ? "#facc15" : t.status.startsWith("exit") ? "#f87171" : "#4ade80"}>
                {t.status === "running" ? "● running" : "✓ done"}
              </Text>
              <Text dimColor color="#7c8390">  {t.cmd.slice(0, 48)}</Text>
            </Text>
          ))}
        </Box>,
      );
      return true;
    }

    case "/recover": {
      const recovery = await io.session.recover();
      if (recovery.recovered) {
        io.push(<Text color="#4ade80">✓ recovered {recovery.tools.length} pending tool call(s) from last turn</Text>);
        for (const tool of recovery.tools) {
          await io.runTurn(`${tool.tool}(${JSON.stringify(tool.args)})`);
        }
      } else {
        io.push(<Text dimColor color="#7c8390">  no pending work to recover</Text>);
      }
      return true;
    }

    case "/index":
    case "/find": {
      void runCodeSlash(line, {
        roots: resolveRepos(io.cfg.repos, process.cwd()),
        push: (n: any) => io.push(<Text color="#7c8390">  {typeof n?.text === "string" ? n.text : String(n?.text ?? n ?? "")}</Text>),
      });
      return true;
    }

    case "/marketplace": {
      const q = arg;
      io.push(<Text dimColor color="#7c8390">  marketplace: {DEFAULT_REGISTRY_URL}</Text>);
      (async () => {
        try {
          const res = q ? await searchPlugins(q, io.cfg) : listInstalled(io.cfg);
          if (typeof res === "string") { io.push(<Text color="#f87171">  {res}</Text>); return; }
          const items = "plugins" in res ? res.plugins : res;
          const list = items as Array<{ name: string; version: string; description: string }>;
          if (!list.length) { io.push(<Text dimColor color="#7c8390">  no results</Text>); return; }
          io.push(
            <Box flexDirection="column">
              {list.map((p) => (
                <Text key={p.name}>  <Text color="#4ade80">✓ {p.name}</Text> <Text dimColor color="#7c8390">v{p.version}</Text> — {p.description}</Text>
              ))}
            </Box>,
          );
        } catch (e: any) { io.push(<Text color="#f87171">  marketplace error: {e?.message ?? e}</Text>); }
      })();
      return true;
    }

    case "/peers": {
      const cs = io.collab;
      if (!cs) { io.push(<Text dimColor color="#7c8390">  collab: not active</Text>); return true; }
      const peers = cs.peers();
      io.push(<Text>  peers: {peers.length ? peers.map((p) => p.name).join(", ") : "(none)"}</Text>);
      const holder = cs.holder();
      io.push(<Text>  turn: <Text color="#a855f7">{holder === cs.actor ? "you" : holder ?? "unknown"}</Text></Text>);
      return true;
    }

    case "/handoff": {
      const cs = io.collab;
      if (!cs) { io.push(<Text dimColor color="#7c8390">  collab: not active</Text>); return true; }
      const target = rest.join(" ").trim();
      if (!target) { io.push(<Text>usage: /handoff &lt;peer name&gt;</Text>); return true; }
      if (!cs.peers().some((p) => p.name === target)) { io.push(<Text color="#f87171">✗ no such peer "{target}" (see /peers)</Text>); return true; }
      if (cs.holder() !== cs.actor) { io.push(<Text color="#f87171">✗ only the turn holder can hand off</Text>); return true; }
      cs.grant(target);
      io.push(<Text color="#4ade80">✓ turn handed to {target}</Text>);
      return true;
    }

    case "/share": {
      const cs = io.collab;
      if (!cs) { io.push(<Text dimColor color="#7c8390">  collab: not active</Text>); return true; }
      io.push(<Text>  invite code:</Text>);
      io.push(<Text dimColor color="#7c8390">  {cs.inviteCode}</Text>);
      return true;
    }

    case "/leave": {
      const cs = io.collab;
      if (!cs) { io.push(<Text dimColor color="#7c8390">  collab: not active</Text>); return true; }
      cs.close();
      io.push(<Text color="#4ade80">✓ left the collab room</Text>);
      return true;
    }

    default:
      io.push(<Text color="#f87171">✗ unknown command {cmd}</Text>);
      return true;
  }
}

async function oauthLogin(pid: string, io: SlashIO): Promise<void> {
  const meta = OAUTH_PROVIDERS[pid];
  if (!meta) {
    io.push(<Text color="#f87171">✗ {pid} has no OAuth flow — try: {Object.keys(OAUTH_PROVIDERS).join(", ")}</Text>);
    return;
  }
  const io2: LoginIO = {
    print: (s) => io.push(<Text>{s}</Text>),
    prompt: async (q) => {
      // Ink can't nest a second TextInput mid-render; fall back to raw stdin.
      process.stdout.write(q);
      return new Promise<string>((res) => {
        let buf = "";
        const onData = (d: Buffer) => {
          buf += d.toString("utf8");
          const nl = buf.indexOf("\n");
          if (nl >= 0) {
            process.stdin.removeListener("data", onData);
            res(buf.slice(0, nl).trim());
          }
        };
        process.stdin.setRawMode?.(false);
        process.stdin.on("data", onData);
      });
    },
  };
  try {
    let cred: Credential;
    const flow = meta.flow ?? "browser";
    if (flow === "device") cred = await loginDevice(pid, io2);
    else if (flow === "import") cred = await loginImport(pid, io2);
    else cred = await loginOauth(pid, io2);
    io.registry.store.put(pid, cred);
    io.clearAuthBanner();
    io.push(<Text color="#4ade80">✓ logged in to {pid}</Text>);
    io.push(<Text dimColor color="#7c8390">  try: /model {pid}/{meta.model_prefix}-…</Text>);
  } catch (e: any) {
    io.push(<Text color="#f87171">✗ login failed: {e?.message ?? String(e)}</Text>);
  }
}

function fmtShort(f: string): string {
  return { openai: "oai", claude: "ant", "openai-responses": "rsp", gemini: "gem" }[f] ?? f;
}

/** Live HEAD probe of a provider base URL — used by /doctor. */
async function probeProvider(baseUrl: string): Promise<{ ok: boolean; ms: number; status?: number; error?: string }> {
  const t0 = Date.now();
  try {
    const res = await fetch(baseUrl, { method: "HEAD", redirect: "follow", signal: AbortSignal.timeout(8000) });
    return { ok: res.ok, ms: Date.now() - t0, status: res.status };
  } catch (e: any) {
    return { ok: false, ms: Date.now() - t0, error: String(e?.message ?? e).slice(0, 120) };
  }
}

/** Render the conversation to markdown or HTML for /export. */
function renderTranscript(session: Session, fmt: string): string {
  const title = session.title || session.id;
  const head = fmt === "html"
    ? `<!doctype html><html><head><meta charset="utf-8"><title>${escapeHtml(title)}</title>
<style>body{font:14px/1.5 ui-monospace,monospace;max-width:880px;margin:2em auto;padding:0 1em;color:#111}
pre{background:#f4f4f4;padding:1em;overflow:auto}.user{color:#0066cc}.tool{color:#888;font-size:12px}
.assistant{color:#008800}h1{border-bottom:1px solid #ccc}</style></head><body>`
    : `# ${title}\n\n`;
  const tail = fmt === "html" ? "</body></html>" : "";
  const body = session.messages.map((m) => {
    const role = m.role;
    const text = textOf(m.content);
    const tools = m.toolCalls?.map((tc) => `- ${tc.name}(${JSON.stringify(tc.arguments).slice(0, 120)})`).join("\n");
    if (fmt === "html") {
      return `<pre class="${role}"><b>[${role}]</b>\n${escapeHtml(text)}${tools ? `\n${escapeHtml(tools)}` : ""}</pre>`;
    }
    return `[${role}] ${text.split("\n").map((l) => "  " + l).join("\n")}${tools ? `\n${tools}` : ""}`;
  }).join("\n\n");
  return head + body + tail;
}

function escapeHtml(s: string): string {
  return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]!));
}

/** Current git branch (best-effort) for /status. */
function gitBranch(cwd: string): string {
  try {
    const head = Bun.spawnSync({ cmd: ["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd, stderr: "ignore", stdout: "pipe" });
    if (head.exitCode !== 0) return "not a git repo";
    return new TextDecoder().decode(head.stdout).trim();
  } catch {
    return "";
  }
}

// ---------- tiny presentational components ----------
import { Box, Text } from "ink";

function ExitNote() {
  return <Text dimColor color="#7c8390">bye</Text>;
}

function HelpList() {
  return (
    <Box flexDirection="column">
      {SLASH_COMMANDS.map((c) => (
        <Text key={c}><Text color="#a855f7">{c.padEnd(14)}</Text><Text dimColor color="#7c8390"> {descOf(c)}</Text></Text>
      ))}
    </Box>
  );
}

export const COMMAND_DESC: Record<string, string> = {
  "/help": "show help", "/model": "switch model", "/models": "list models",
  "/providers": "list providers", "/auth": "add credentials", "/logout": "clear credentials",
  "/new": "new session", "/clear": "clear context", "/compact": "fold old context into a digest",
  "/sessions": "list sessions", "/resume": "resume a session", "/mcp": "manage MCP servers",
  "/skills": "list skills", "/plugin": "manage plugins", "/cost": "session cost",
  "/usage": "token usage stats", "/context": "context usage", "/config": "show config file + values",
  "/status": "session + provider status", "/memory": "show GOAT.md", "/rename": "rename the session",
  "/export": "save the conversation (md/html)", "/doctor": "diagnose install (live probe)",
  "/init": "create GOAT.md", "/review": "review a PR", "/undo": "revert last turn's file changes",
  "/diff": "show every file change made this session (+/- lines per file)",
  "/agents": "list custom subagents (task subagent_type values)",
  "/tasks": "list background bash tasks", "/ultraplan": "decompose into parallel scouts → unified plan",
  "/quit": "exit",
  "/rewind": "jump transcript + files back to a turn", "/search": "full-text search saved sessions",
  "/permissions": "list always-allow rules this session",
  "/index": "build/refresh the workspace code index", "/find": "ranked symbol lookup across repos",
  "/share": "invite into this session (relay)", "/leave": "leave the collab session",
  "/peers": "list connected peers", "/handoff": "give the turn to a peer",
  "/marketplace": "browse/install plugins",
  "/recover": "recover pending tool calls from a crashed turn",
  "/fork": "create a branch from current session (preserves conversation history)",
};

function descOf(cmd: string): string {
  return COMMAND_DESC[cmd] ?? "";
}
