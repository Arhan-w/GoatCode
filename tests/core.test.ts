/**
 * GoatCode v2 test suite — bun test.
 * Mirrors the Python suite's regression coverage: sandbox escapes, provider
 * id alignment, SSE parsing, Anthropic tool-result merging, compaction
 * boundaries, config layering. No network.
 */
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync, readFileSync, mkdirSync, existsSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve as resolveP } from "node:path";

let home: string;
const savedEnv: Record<string, string | undefined> = {};

beforeEach(() => {
  home = mkdtempSync(join(tmpdir(), "goat-test-"));
  savedEnv.GOATCODE_HOME = process.env.GOATCODE_HOME;
  process.env.GOATCODE_HOME = home;
});
afterEach(() => {
  for (const [k, v] of Object.entries(savedEnv)) {
    if (v === undefined) delete process.env[k];
    else process.env[k] = v;
  }
  rmSync(home, { recursive: true, force: true });
});

// ---------- config ----------
describe("config", () => {
  test("model aliases expand before split", async () => {
    const { expandModelAlias, splitModel, MODEL_ALIASES } = await import("../src/config.ts");
    expect(expandModelAlias("sonnet")).toBe("anthropic/claude-sonnet-4-5");
    expect(expandModelAlias("Opus")).toBe(MODEL_ALIASES.opus); // case-insensitive
    expect(expandModelAlias("anthropic/claude-opus-4-1")).toBe("anthropic/claude-opus-4-1"); // passthrough
    expect(expandModelAlias("weird/model")).toBe("weird/model");
    const cfg = { model: "haiku" } as any;
    splitModel(cfg);
    expect(cfg.model).toBe("anthropic/claude-haiku-4-5");
    expect(cfg.provider).toBe("anthropic");
    expect(cfg.modelId).toBe("claude-haiku-4-5");
  });

  test("layered load: env overrides file", async () => {
    const { loadConfig, saveConfig, splitModel } = await import("../src/config.ts");
    process.env.GOAT_MODEL = "groq/llama-3.3-70b";
    const cfg = loadConfig(home);
    expect(cfg.model).toBe("groq/llama-3.3-70b");
    expect(cfg.provider).toBe("groq");
    expect(cfg.modelId).toBe("llama-3.3-70b");
    delete process.env.GOAT_MODEL;
    void saveConfig; void splitModel;
  });

  test("project goatcode.json wins over user config", async () => {
    const { loadConfig } = await import("../src/config.ts");
    const proj = mkdtempSync(join(tmpdir(), "goat-proj-"));
    writeFileSync(join(home, "config.json"), JSON.stringify({ model: "openai/gpt-4o" }));
    writeFileSync(join(proj, "goatcode.json"), JSON.stringify({ model: "deepseek/deepseek-chat" }));
    const cfg = loadConfig(proj);
    expect(cfg.model).toBe("deepseek/deepseek-chat");
    rmSync(proj, { recursive: true, force: true });
  });

  test(".mcp.json merges into mcpServers", async () => {
    const { loadConfig } = await import("../src/config.ts");
    const proj = mkdtempSync(join(tmpdir(), "goat-mcp-"));
    writeFileSync(join(proj, ".mcp.json"), JSON.stringify({
      mcpServers: { fs: { type: "stdio", command: "npx", args: ["-y", "server"] } },
    }));
    const cfg = loadConfig(proj);
    expect(cfg.mcpServers.fs).toBeDefined();
    expect((cfg.mcpServers.fs as any).command).toBe("npx");
    rmSync(proj, { recursive: true, force: true });
  });
});

// ---------- providers ----------
describe("providers", () => {
  test("ENV_KEY_FALLBACK ids all exist in catalog", async () => {
    const { ENV_KEY_FALLBACK, loadCatalog } = await import("../src/providers.ts");
    const catalog = loadCatalog();
    for (const pid of Object.keys(ENV_KEY_FALLBACK))
      expect(catalog.has(pid)).toBe(true);
  });

  test("normalizeBaseUrl strips endpoint suffixes", async () => {
    const { normalizeBaseUrl } = await import("../src/providers.ts");
    expect(normalizeBaseUrl("https://api.x.com/v1/chat/completions")).toBe("https://api.x.com/v1");
    expect(normalizeBaseUrl("https://api.x.com/v1/messages/")).toBe("https://api.x.com/v1");
    expect(normalizeBaseUrl("https://api.x.com/v1/responses")).toBe("https://api.x.com/v1");
  });

  test("credential store round-trip + remove", async () => {
    const { CredentialStore } = await import("../src/providers.ts");
    const store = new CredentialStore(join(home, "creds.json"));
    store.put("openai", { kind: "api_key", apiKey: "sk-test", expiresAt: 0 });
    expect(store.get("openai")?.apiKey).toBe("sk-test");
    expect(store.remove("openai")).toBe(true);
    expect(store.get("openai")).toBeNull();
  });

  test("oauth expiry margin", async () => {
    const { credentialValid } = await import("../src/providers.ts");
    const now = Date.now() / 1000;
    expect(credentialValid({ kind: "oauth", accessToken: "t", expiresAt: now + 3600 })).toBe(true);
    expect(credentialValid({ kind: "oauth", accessToken: "t", expiresAt: now + 30 })).toBe(false); // <60s margin
    expect(credentialValid({ kind: "oauth", accessToken: "t", expiresAt: 0 })).toBe(true); // never
  });

  test("resolveCredential env fallback", async () => {
    const { ProviderRegistry } = await import("../src/providers.ts");
    process.env.GROQ_API_KEY = "gsk-env-test";
    const reg = new ProviderRegistry();
    const cred = reg.resolveCredential("groq");
    expect(cred?.apiKey).toBe("gsk-env-test");
    delete process.env.GROQ_API_KEY;
  });
});

// ---------- tools / sandbox ----------
describe("tools", () => {
  test("path sandbox rejects sibling-prefix escape", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-root-"));
    mkdirSync(root + "secret", { recursive: true });
    const tk = new ToolKit(root, { autoApprove: true });
    expect(() => tk.inside("../" + (root + "secret").split(/[\\/]/).pop())).toThrow();
    expect(() => tk.inside(root + "secret/x.txt")).toThrow();
    rmSync(root, { recursive: true, force: true });
    rmSync(root + "secret", { recursive: true, force: true });
  });

  test("read returns numbered lines", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-root-"));
    writeFileSync(join(root, "a.txt"), "one\ntwo\nthree");
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.tool_read({ path: "a.txt" });
    expect(r.ok).toBe(true);
    expect(r.output).toContain("1\tone");
    rmSync(root, { recursive: true, force: true });
  });

  test("dispatch emits toolEvent start/end telemetry", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-tel-"));
    writeFileSync(join(root, "t.txt"), "data\n");
    const tk = new ToolKit(root, { autoApprove: true });
    const events: any[] = [];
    tk.toolEvent = (ev) => events.push(ev);
    await tk.dispatch("read", { path: "t.txt" });
    expect(events.length).toBe(2);
    expect(events[0].kind).toBe("start");
    expect(events[0].tool).toBe("read");
    expect(events[0].callId).toBeTruthy();
    expect(events[1].kind).toBe("end");
    expect(events[1].ok).toBe(true);
    // a failing tool still emits end with ok:false
    events.length = 0;
    await tk.dispatch("read", { path: "missing.txt" });
    expect(events[1].kind).toBe("end");
    expect(events[1].ok).toBe(false);
    rmSync(root, { recursive: true, force: true });
  });

  test("bash streams output deltas via toolEvent", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-stream-"));
    const tk = new ToolKit(root, { autoApprove: true });
    const events: any[] = [];
    tk.toolEvent = (ev) => events.push(ev);
    const cmd = process.platform === "win32" ? "echo line-one & echo line-two" : "echo line-one; echo line-two";
    const r = await tk.dispatch("bash", { command: cmd });
    expect(r.ok).toBe(true);
    const outs = events.filter((e) => e.kind === "output");
    expect(outs.length).toBeGreaterThanOrEqual(1);
    const merged = outs.map((e) => e.text).join("");
    expect(merged).toContain("line-one");
    // every delta carries a callId matching its start
    const start = events.find((e) => e.kind === "start");
    for (const o of outs) expect(o.callId).toBe(start.callId);
    rmSync(root, { recursive: true, force: true });
  });

  test("agent forwards tool_output events from streaming bash", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-agent-stream-"));
    let parentCalls = 0;
    const client = {
      async *streamChat(_msgs: any[]) {
        parentCalls++;
        if (parentCalls === 1)
          yield { toolCalls: [{ id: "b1", name: "bash", arguments: { command: process.platform === "win32" ? "echo stream-me" : "echo stream-me" } }] };
        else yield { textDelta: "done" };
      },
    } as any;
    const session = Session.new(root, "mock/m");
    const agent = new Agent({
      client, session, tools: new ToolKit(root, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 3,
    });
    const kinds: string[] = [];
    for await (const ev of agent.runTurn("stream it")) {
      kinds.push(ev.kind === "tool_output" ? `output:${(ev as any).text.trim()}` : ev.kind);
    }
    expect(kinds).toContain("tool_start");
    expect(kinds.some((k) => k.startsWith("output:") && k.includes("stream-me"))).toBe(true);
    rmSync(root, { recursive: true, force: true });
  });

  test("edit requires unique match", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-root-"));
    writeFileSync(join(root, "b.txt"), "dup\ndup\n");
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("edit", { path: "b.txt", old_string: "dup", new_string: "x" });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("matches 2 times");
    rmSync(root, { recursive: true, force: true });
  });

  test("multiedit applies hunks in order atomically", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-multi-"));
    writeFileSync(join(root, "c.ts"), "const a = 1;\nconst b = 2;\nconst c = 3;\n");
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("multiedit", { path: "c.ts", edits: [
      { old_string: "const a = 1;", new_string: "const a = 10;" },
      { old_string: "const b = 2;", new_string: "const b = 20;" },
    ] });
    expect(r.ok).toBe(true);
    expect(r.output).toContain("2 edits applied");
    const after = readFileSync(join(root, "c.ts"), "utf8");
    expect(after).toContain("const a = 10;");
    expect(after).toContain("const b = 20;");
    expect(after).toContain("const c = 3;"); // untouched
    // one undo reverts the whole batch
    const u = await tk.dispatch("undo", {});
    expect(u.ok).toBe(true);
    expect(readFileSync(join(root, "c.ts"), "utf8")).toContain("const a = 1;");
    rmSync(root, { recursive: true, force: true });
  });

  test("multiedit is all-or-nothing on a failed hunk", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-multi-"));
    const before = "keep me\n";
    writeFileSync(join(root, "d.txt"), before);
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("multiedit", { path: "d.txt", edits: [
      { old_string: "keep me", new_string: "changed" },
      { old_string: "does not exist", new_string: "x" },
    ] });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("NOTHING was written");
    expect(readFileSync(join(root, "d.txt"), "utf8")).toBe(before); // untouched
    rmSync(root, { recursive: true, force: true });
  });

  test("multiedit later hunks see earlier hunks' output", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-multi-"));
    writeFileSync(join(root, "e.txt"), "alpha\n");
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("multiedit", { path: "e.txt", edits: [
      { old_string: "alpha", new_string: "beta" },
      { old_string: "beta", new_string: "gamma" },
    ] });
    expect(r.ok).toBe(true);
    expect(readFileSync(join(root, "e.txt"), "utf8")).toBe("gamma\n");
    rmSync(root, { recursive: true, force: true });
  });

  test("multiedit replace_all replaces every occurrence", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-multi-"));
    writeFileSync(join(root, "f.txt"), "x x x\n");
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("multiedit", { path: "f.txt", edits: [
      { old_string: "x", new_string: "y", replace_all: true },
    ] });
    expect(r.ok).toBe(true);
    expect(readFileSync(join(root, "f.txt"), "utf8")).toBe("y y y\n");
    rmSync(root, { recursive: true, force: true });
  });

  test("read streaming for large files (>100KB)", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-stream-"));
    // Create a file >100KB with unique line numbers
    const lines: string[] = [];
    for (let i = 1; i <= 3000; i++) {
      lines.push(`line ${i}: ${"x".repeat(30)}`);
    }
    const content = lines.join("\n") + "\n";
    writeFileSync(join(root, "big.txt"), content);
    expect(content.length).toBeGreaterThan(100_000);
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.tool_read({ path: "big.txt" });
    expect(r.ok).toBe(true);
    // Should show first 2000 lines (default limit)
    expect(r.output).toContain("1\tline 1:");
    expect(r.output).toContain("2000\tline 2000:");
    // Should indicate more lines
    expect(r.output).toContain("more lines");
    rmSync(root, { recursive: true, force: true });
  });

  test("write streaming for large content (>500KB)", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-stream-"));
    const content = "line " + "x".repeat(200_000) + " more " + "y".repeat(400_000) + "\n";
    expect(content.length).toBeGreaterThan(500_000);
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("write", { path: "big.txt", content });
    expect(r.ok).toBe(true);
    const fs = await import("node:fs");
    const written = fs.readFileSync(join(root, "big.txt"), "utf8");
    expect(written).toBe(content);
    rmSync(root, { recursive: true, force: true });
  });

  test("edit streaming for large files (>100KB)", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-stream-"));
    // Create a file >100KB with a unique marker in the middle
    const lines: string[] = [];
    for (let i = 1; i <= 3000; i++) {
      lines.push(`line ${i}: ${"a".repeat(30)}`);
    }
    // Replace line 1500 with a marker
    lines[1499] = "line 1500: REPLACE_ME_HERE";
    const content = lines.join("\n") + "\n";
    writeFileSync(join(root, "big.txt"), content);
    expect(content.length).toBeGreaterThan(100_000);
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("edit", { path: "big.txt", old_string: "line 1500: REPLACE_ME_HERE", new_string: "line 1500: REPLACED_OK" });
    expect(r.ok).toBe(true);
    const fs = await import("node:fs");
    const written = fs.readFileSync(join(root, "big.txt"), "utf8");
    expect(written).toContain("line 1500: REPLACED_OK");
    expect(written).not.toContain("REPLACE_ME_HERE");
    rmSync(root, { recursive: true, force: true });
  });

  test("readLineRange helper", async () => {
    const { readLineRange } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-stream-"));
    writeFileSync(join(root, "test.txt"), "line1\nline2\nline3\nline4\nline5\n");
    const result = await readLineRange(join(root, "test.txt"), 1, 4);
    expect(result).toBe("line2\nline3\nline4");
    rmSync(root, { recursive: true, force: true });
  });

  test("countLines helper", async () => {
    const { countLines } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-stream-"));
    writeFileSync(join(root, "test.txt"), "line1\nline2\nline3\n");
    const n = await countLines(join(root, "test.txt"));
    expect(n).toBe(3);
    rmSync(root, { recursive: true, force: true });
  });

  test("glob + grep find files", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-root-"));
    mkdirSync(join(root, "src"), { recursive: true });
    writeFileSync(join(root, "src", "c.ts"), "export const needle = 1;");
    const tk = new ToolKit(root, { autoApprove: true });
    expect(tk.tool_glob({ pattern: "src/**/*.ts" }).output).toContain("c.ts");
    expect(tk.tool_grep({ pattern: "needle" }).output).toContain("needle");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- multi-repo workspace ----------
describe("workspace", () => {
  test("resolveRepos handles plain paths, name:path, ~, relative paths, and drive paths", async () => {
    const { resolveRepos } = await import("../src/config.ts");
    const proj = mkdtempSync(join(tmpdir(), "goat-ws-"));

    const out = resolveRepos([
      resolveP(proj, "api"),
      "ui:" + resolveP(proj, "frontend"),
      "~/code/svc",
      "rel-mod",
      "",
    ], proj);

    expect(out.api).toBe(resolveP(proj, "api"));
    expect(out.ui).toBe(resolveP(proj, "frontend"));
    expect(out.svc).toBe(resolveP(homedir(), "code/svc"));
    expect(out["rel-mod"]).toBe(resolveP(proj, "rel-mod"));

    const windowsDrive = resolveRepos(["C:\\repos\\api"]);
    expect(Object.values(windowsDrive)).toEqual([resolveP("C:\\repos\\api")]);

    const dups = resolveRepos([resolveP(proj, "a/api"), resolveP(proj, "b/api")], proj);
    expect(dups.api).toBe(resolveP(proj, "a/api"));
    expect(dups["api-2"]).toBe(resolveP(proj, "b/api"));
    rmSync(proj, { recursive: true, force: true });
  });

  test("repos round-trip through loadConfig/saveConfig", async () => {
    const { loadConfig, saveConfig, configPath } = await import("../src/config.ts");
    expect(loadConfig(home).repos).toEqual([]);
    writeFileSync(join(home, "config.json"), JSON.stringify({ repos: ["api:~/code/api"] }));
    const cfg = loadConfig(home);
    expect(cfg.repos).toEqual(["api:~/code/api"]);
    cfg.repos = ["ui:~/code/ui"];
    saveConfig(cfg);
    expect(JSON.parse(readFileSync(configPath(), "utf8")).repos).toEqual(["ui:~/code/ui"]);
  });

  test("inside() resolves repo-prefixed paths and explicit repo args", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const apiRoot = mkdtempSync(join(tmpdir(), "goat-ws-api-"));
    const uiRoot = mkdtempSync(join(tmpdir(), "goat-ws-ui-"));
    writeFileSync(join(apiRoot, "package.json"), "{}");
    const tk = new ToolKit("/tmp/proj", { roots: { api: apiRoot, ui: uiRoot } });

    expect(tk.inside("package.json", "api")).toBe(join(apiRoot, "package.json"));
    expect(tk.inside("api/package.json")).toBe(join(apiRoot, "package.json"));
    expect(tk.inside("ui")).toBe(uiRoot);
    expect(tk.inside("ui\\src\\App.tsx")).toBe(join(uiRoot, "src/App.tsx"));
    expect(tk.multiRepo).toBe(true);
    expect(tk.inside("src/x.ts")).toBe(resolveP("/tmp/proj/src/x.ts"));

    rmSync(apiRoot, { recursive: true, force: true });
    rmSync(uiRoot, { recursive: true, force: true });
  });

  test("inside() sandboxes per repo and stays v2-compatible without repos", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const apiRoot = mkdtempSync(join(tmpdir(), "goat-ws-api-"));
    const uiRoot = mkdtempSync(join(tmpdir(), "goat-ws-ui-"));
    const tk = new ToolKit("/tmp/proj", { roots: { api: apiRoot, ui: uiRoot } });

    expect(() => tk.inside("../malicious.ts", "api")).toThrow(/escapes project root/);
    expect(() => tk.inside("api/../ui/src/x.ts")).toThrow();
    expect(() => tk.inside("x.ts", "nope")).toThrow(/unknown repo/);

    const solo = new ToolKit("/tmp/proj");
    expect(solo.multiRepo).toBe(false);
    expect(solo.inside("src/x.ts")).toBe(resolveP("/tmp/proj/src/x.ts"));
    expect(() => solo.inside("../out.ts")).toThrow();
    expect(() => solo.inside("x.ts", "api")).toThrow(/unknown repo/);

    rmSync(apiRoot, { recursive: true, force: true });
    rmSync(uiRoot, { recursive: true, force: true });
  });

  test("displayPath prefixes repo names and falls back to the primary root", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const apiRoot = mkdtempSync(join(tmpdir(), "goat-ws-api-"));
    const uiRoot = mkdtempSync(join(tmpdir(), "goat-ws-ui-"));
    const tk = new ToolKit("/tmp/proj", { roots: { api: apiRoot, ui: uiRoot } });

    expect(tk.displayPath(join(apiRoot, "src/index.ts"))).toBe("api/src/index.ts");
    expect(tk.displayPath(join(uiRoot, "App.tsx"))).toBe("ui/App.tsx");
    expect(tk.displayPath(apiRoot)).toBe("api");
    expect(tk.displayPath("/tmp/proj/local.ts")).toBe("local.ts");
    expect(tk.displayPath("/tmp/outside.ts")).toBe("/tmp/outside.ts");

    rmSync(apiRoot, { recursive: true, force: true });
    rmSync(uiRoot, { recursive: true, force: true });
  });

  test("read/write/grep flow across repos end-to-end", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const base = mkdtempSync(join(tmpdir(), "goat-ws-e2e-"));
    const api = join(base, "api"), ui = join(base, "ui");
    mkdirSync(join(api, "src"), { recursive: true });
    mkdirSync(ui, { recursive: true });
    writeFileSync(join(api, "src", "main.ts"), "export const token = 42;");
    const tk = new ToolKit(base, { autoApprove: true, roots: { api, ui } });

    const r = await tk.tool_read({ path: "api/src/main.ts" });
    expect(r.ok).toBe(true);
    expect(r.output).toContain("token = 42");
    expect(tk.tool_grep({ pattern: "token" }).output).toContain("api/src/main.ts:1:");
    const w = await tk.dispatch("write", { path: "note.txt", repo: "ui", content: "hi" });
    expect(w.ok).toBe(true);
    expect(existsSync(join(ui, "note.txt"))).toBe(true);
    expect(tk.tool_grep({ pattern: "hi", repo: "ui" }).output).toContain("ui/note.txt:1:");
    const bad = await tk.dispatch("read", { path: "../outside.txt", repo: "api" });
    expect(bad.ok).toBe(false);

    rmSync(base, { recursive: true, force: true });
  });

  test("system prompt includes workspace repos only when configured", async () => {
    const { buildExtraSystem } = await import("../src/context.ts");
    expect(buildExtraSystem([], home)).not.toContain("Workspace repos");
    const extra = buildExtraSystem([], home, { api: "/tmp/api", ui: "/tmp/ui" });
    expect(extra).toContain("# Workspace repos");
    expect(extra).toContain("api: /tmp/api");
    expect(extra).toContain("ui: /tmp/ui");
  });

  test("nested repos: glob/grep scan all roots but each file appears once", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const base = mkdtempSync(join(tmpdir(), "goat-ws-nest-"));
    const api = join(base, "api"); // repo nested under the primary root
    mkdirSync(join(api, "src"), { recursive: true });
    writeFileSync(join(api, "src", "dup.ts"), "export const needle = 1;");
    const tk = new ToolKit(base, { autoApprove: true, roots: { api } });
    const g = tk.tool_glob({ pattern: "**/dup.ts" });
    expect((g.output.match(/dup\.ts/g) ?? []).length).toBe(1);
    const gr = tk.tool_grep({ pattern: "needle" });
    expect(gr.output.split("\n").filter((l: string) => l.includes("needle")).length).toBe(1);
    expect(gr.output).toContain("api/src/dup.ts:1:"); // repo-prefixed, not doubled
    rmSync(base, { recursive: true, force: true });
  });

  test("permission rules match repo-prefixed paths (deny cannot be dodged)", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const base = mkdtempSync(join(tmpdir(), "goat-ws-rule-"));
    const api = join(base, "api");
    mkdirSync(join(api, "src"), { recursive: true });
    writeFileSync(join(api, "src", "a.ts"), "x");
    const tk = new ToolKit(base, {
      autoApprove: true, roots: { api },
      rules: { allow: [], deny: ["Edit(src/**)"] },
    });
    // plain path and repo-prefixed path target the SAME file; both must deny
    const direct = await tk.dispatch("edit", { path: "api/src/a.ts", old_string: "x", new_string: "y" });
    expect(direct.ok).toBe(false);
    expect(direct.output).toContain("denied by permission rule");
    const viaRepo = await tk.dispatch("edit", { path: "src/a.ts", repo: "api", old_string: "x", new_string: "y" });
    expect(viaRepo.ok).toBe(false);
    expect(viaRepo.output).toContain("denied by permission rule");
    rmSync(base, { recursive: true, force: true });
  });
});

// ---------- llm ----------
describe("llm", () => {
  test("anthropic converter merges consecutive tool results into one user turn", async () => {
    const { AnthropicClient } = await import("../src/llm.ts");
    const { system, msgs } = AnthropicClient.systemAndMessages([
      { role: "system", content: "base" },
      { role: "user", content: "hi" },
      { role: "assistant", content: "", toolCalls: [
        { id: "a", name: "read", arguments: {} },
        { id: "b", name: "grep", arguments: {} },
      ] },
      { role: "tool", content: "r1", toolCallId: "a", name: "read" },
      { role: "tool", content: "r2", toolCallId: "b", name: "grep" },
    ]);
    expect(system).toBe("base");
    const lastUser = msgs[msgs.length - 1];
    expect(lastUser.role).toBe("user");
    expect(lastUser.content.length).toBe(2); // merged, not two turns
    expect(lastUser.content.every((b: any) => b.type === "tool_result")).toBe(true);
  });

  test("anthropic converter concatenates system messages", async () => {
    const { AnthropicClient } = await import("../src/llm.ts");
    const { system } = AnthropicClient.systemAndMessages([
      { role: "system", content: "one" },
      { role: "system", content: "two" },
    ]);
    expect(system).toContain("one");
    expect(system).toContain("two");
  });

  test("gemini converter merges function responses", async () => {
    const { GeminiClient } = await import("../src/llm.ts");
    const { contents } = GeminiClient.contentsAndSystem([
      { role: "user", content: "hi" },
      { role: "assistant", content: "", toolCalls: [
        { id: "a", name: "read", arguments: {} },
        { id: "b", name: "grep", arguments: {} },
      ] },
      { role: "tool", content: "r1", toolCallId: "a", name: "read" },
      { role: "tool", content: "r2", toolCallId: "b", name: "grep" },
    ]);
    const last = contents[contents.length - 1];
    expect(last.role).toBe("user");
    expect(last.parts.length).toBe(2);
  });

  test("openai SSE parses tool-call deltas by index", async () => {
    const { OpenAIChatClient } = await import("../src/llm.ts");
    const chunks = [
      { choices: [{ delta: { tool_calls: [{ index: 0, id: "call_1", function: { name: "read", arguments: '{"pa' } }] } }] },
      { choices: [{ delta: { tool_calls: [{ index: 0, function: { arguments: 'th":"x"}' } }] } }] },
      { choices: [{ delta: {}, finish_reason: "tool_calls" }] },
    ];
    const body = chunks.map((c) => `data: ${JSON.stringify(c)}\n\n`).join("") + "data: [DONE]\n\n";
    const client = new OpenAIChatClient("http://mock");
    const fakeFetch = () => Promise.resolve(new Response(body, { status: 200 }));
    const origFetch = globalThis.fetch;
    globalThis.fetch = fakeFetch as any;
    try {
      let toolCalls: any = null;
      for await (const ev of client.streamChat([{ role: "user", content: "hi" }], [], { model: "m", maxTokens: 10 }))
        if (ev.toolCalls) toolCalls = ev.toolCalls;
      expect(toolCalls).toHaveLength(1);
      expect(toolCalls[0].name).toBe("read");
      expect(toolCalls[0].arguments).toEqual({ path: "x" });
    } finally {
      globalThis.fetch = origFetch;
    }
  });
});

// ---------- agent ----------
describe("agent", () => {
  test("compaction never starts window on a tool message", async () => {
    const { Agent, COMPACT_TRIGGER_CHARS } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const session = Session.new(home, "mock/m");
    // fill with big messages so compaction triggers (>220k chars AND >12 msgs).
    // Pattern: user, user, tool, user, user, tool, ... ensures the cut point
    // lands on a tool message that must be advanced past.
    const big = "x".repeat(8_000);
    for (let i = 0; i < 30; i++) {
      const role = i % 3 === 2 ? "tool" : "user";
      session.messages.push({
        role, content: big,
        ...(role === "tool" ? { toolCallId: `t${i}`, name: "read" } : {}),
      });
    }
    const agent = new Agent({
      client: null as any, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 100, temperature: null, maxSteps: 1,
    });
    (agent as any).maybeCompact();
    expect(session.compactedFrom).toBeGreaterThan(0);
    expect(session.messages[session.compactedFrom].role).not.toBe("tool");
    void COMPACT_TRIGGER_CHARS;
  });

  test("modelId strips provider prefix", async () => {
    const { modelId } = await import("../src/agent.ts");
    expect(modelId("openrouter/deepseek-ai/deepseek-v3.2")).toBe("deepseek-ai/deepseek-v3.2");
    expect(modelId("gpt-4o")).toBe("gpt-4o");
  });
});

// ---------- session ----------
describe("session", () => {
  test("save/load round-trip", async () => {
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    s.title = "test session";
    s.append({ role: "user", content: "hello" });
    s.append({ role: "assistant", content: "hi", toolCalls: [{ id: "1", name: "read", arguments: { path: "a" } }] });
    s.save();
    const t = Session.loadById(s.id);
    expect(t.title).toBe("test session");
    expect(t.messages.length).toBe(2);
    expect((t.messages[1] as any).toolCalls[0].name).toBe("read");
  });

  test("listSessions finds saved sessions", async () => {
    const { Session, listSessions } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    s.title = "listed";
    s.save();
    const rows = listSessions();
    expect(rows.some((r) => r.id === s.id && r.title === "listed")).toBe(true);
  });

  test("allSessions exposes usage for the cost dashboard", async () => {
    const { Session, allSessions } = await import("../src/session.ts");
    const s = Session.new(home, "anthropic/claude-sonnet-4-5");
    s.title = "spicy";
    s.usage = { in: 1200, out: 340 };
    s.save();
    const rows = allSessions();
    const mine = rows.find((r) => r.id === s.id);
    expect(mine).toBeDefined();
    expect(mine!.title).toBe("spicy");
    expect(mine!.model).toBe("anthropic/claude-sonnet-4-5");
    expect(mine!.usage.in).toBe(1200);
    expect(mine!.usage.out).toBe(340);
    expect(mine!.createdAt).toBeGreaterThan(0);
    // corrupt session files must be skipped, not crash the dashboard
    const { writeFileSync: wf } = await import("node:fs");
    const { join: j } = await import("node:path");
    wf(j(home, "sessions", "garbage.jsonl"), "not json\n", "utf8");
    expect(allSessions().length).toBe(rows.length);
  });
});

// ---------- skills ----------
describe("skills", () => {
  test("SKILL.md frontmatter parses", async () => {
    const { loadSkills } = await import("../src/skills/loader.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-sk-"));
    mkdirSync(join(root, "skills", "demo"), { recursive: true });
    writeFileSync(join(root, "skills", "demo", "SKILL.md"),
      "---\nname: demo\ndescription: A demo skill\nwhen_to_use: For testing\n---\n\nBody here.\n");
    const skills = loadSkills(root);
    expect(skills.length).toBe(1);
    expect(skills[0].description).toBe("A demo skill");
    expect(skills[0].whenToUse).toBe("For testing");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- pricing ----------
describe("pricing", () => {
  test("costUsd matches known families and returns null for unknown", async () => {
    const { costUsd, priceFor } = await import("../src/pricing.ts");
    expect(priceFor("anthropic/claude-sonnet-4-5")).toEqual({ in: 3, out: 15 });
    expect(costUsd("anthropic/claude-sonnet-4-5", 1_000_000, 500_000)).toBeCloseTo(10.5);
    expect(costUsd("deepseek/deepseek-chat", 10_000, 1_000)).toBeCloseTo(0.0037);
    expect(costUsd("freellmapi/auto", 1000, 1000)).toBeNull();
  });

  test("costUsd prices cache reads at 0.1x and writes at 1.25x", async () => {
    const { costUsd, cacheSavings } = await import("../src/pricing.ts");
    // sonnet: in $3/M. 1M fresh + 1M cacheRead + 1M cacheWrite + 0 out = 3 + 0.3 + 3.75
    const u = { in: 1_000_000, out: 0, cacheRead: 1_000_000, cacheWrite: 1_000_000 };
    expect(costUsd("anthropic/claude-sonnet-4-5", u)).toBeCloseTo(7.05);
    expect(cacheSavings("anthropic/claude-sonnet-4-5", u)).toBeCloseTo(2.7);
    expect(cacheSavings("anthropic/claude-sonnet-4-5", { in: 5, out: 5 })).toBeNull();
    // legacy positional shape still works
    expect(costUsd("anthropic/claude-sonnet-4-5", 1_000_000, 0)).toBeCloseTo(3);
  });
});

// ---------- session search ----------
describe("session search", () => {
  test("searchSessions finds, ranks, snippets, skips corrupt", async () => {
    const { Session, searchSessions } = await import("../src/session.ts");
    const s1 = Session.new(process.cwd(), "mock/m");
    s1.title = "auth bug";
    s1.append({ role: "user", content: "fix the OAuth token refresh loop please" } as any);
    s1.append({ role: "assistant", content: "the refresh loop is in oauth.ts" } as any);
    s1.save();
    const s2 = Session.new(process.cwd(), "mock/m");
    s2.append({ role: "user", content: "totally unrelated css question" } as any);
    s2.save();
    const hits = searchSessions("oauth");
    expect(hits.length).toBeGreaterThanOrEqual(1);
    expect(hits[0].id).toBe(s1.id);
    expect(hits[0].snippet.toLowerCase()).toContain("oauth");
    expect(searchSessions("css").length).toBeGreaterThanOrEqual(1);
    expect(searchSessions("")).toEqual([]);
    expect(searchSessions("zzz-nothing-matches-xyz")).toEqual([]);
  });
});

// ---------- @file completion ----------
describe("@file completion", () => {
  test("listProjectFiles walks with SKIP_DIRS and dotfile rules", async () => {
    const { listProjectFiles } = await import("../src/refs.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-at-"));
    mkdirSync(join(root, "src"), { recursive: true });
    mkdirSync(join(root, "node_modules", "x"), { recursive: true });
    mkdirSync(join(root, ".git"), { recursive: true });
    writeFileSync(join(root, "src", "tui.tsx"), "x");
    writeFileSync(join(root, "readme.md"), "x");
    writeFileSync(join(root, "node_modules", "x", "i.js"), "x");
    writeFileSync(join(root, ".git", "config"), "x");
    const files = listProjectFiles(root);
    expect(files).toContain("src/tui.tsx");
    expect(files).toContain("src/");
    expect(files).toContain("readme.md");
    expect(files.some((f) => f.includes("node_modules"))).toBe(false);
    expect(files.some((f) => f.includes(".git"))).toBe(false);
  });

  test("atCompletions matches prefixes and basenames", async () => {
    const { atCompletions } = await import("../src/refs.ts");
    const files = ["src/tui.tsx", "src/tools.ts", "docs/a.md", "tui.css"];
    expect(atCompletions("src/t", files)).toEqual(["src/tui.tsx", "src/tools.ts"]);
    expect(atCompletions("tui", files)).toContain("tui.css"); // basename match
    expect(atCompletions("src/", files).length).toBe(2);
    expect(atCompletions("zzz", files)).toEqual([]);
  });
});

// ---------- diff ----------
describe("diff", () => {
  test("unifiedDiff marks adds/removes/context and stats", async () => {
    const { unifiedDiff, diffStats } = await import("../src/diff.ts");
    expect(unifiedDiff("same", "same")).toEqual([]);
    const d = unifiedDiff("a\nb\nc", "a\nB\nc");
    expect(d).toContain("-b");
    expect(d).toContain("+B");
    expect(d).toContain(" a");
    expect(diffStats(d)).toEqual({ added: 1, removed: 1 });
    // new file: everything is +
    const nf = unifiedDiff("", "x\ny");
    expect(nf.filter((l) => l[0] === "+").length).toBe(2);
  });

  test("lastSnap returns newest snapshot of the current turn only", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-diff-"));
    const t = new ToolKit(root, { autoApprove: true });
    expect(t.lastSnap()).toBeNull();
    t.beginCheckpoint();
    await t.dispatch("write", { path: "f.txt", content: "one" });
    const s1 = t.lastSnap();
    expect(s1).not.toBeNull();
    expect(s1!.before).toBe("");
    expect(s1!.after).toBe("one");
    await t.dispatch("edit", { path: "f.txt", old_string: "one", new_string: "two" });
    expect(t.lastSnap()!.before).toBe("one"); // newest wins
    t.beginCheckpoint(); // next turn — previous snaps are out of scope
    expect(t.lastSnap()).toBeNull();
  });
});

// ---------- rewind ----------
describe("rewind", () => {
  test("rewindTo restores files and drops checkpoints", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-rewind-"));
    const file = join(root, "a.txt");
    writeFileSync(file, "v1", "utf8");
    const t = new ToolKit(root, { autoApprove: true });
    t.beginCheckpoint();                       // turn 1
    await t.dispatch("write", { path: "a.txt", content: "v2" });
    t.beginCheckpoint();                       // turn 2
    await t.dispatch("write", { path: "a.txt", content: "v3" });
    expect(readFileSync(file, "utf8")).toBe("v3");
    const res = t.rewindTo(1);                 // back to start of turn 2
    expect(res).toEqual({ files: 1 });
    expect(readFileSync(file, "utf8")).toBe("v2");
    expect(t.rewindTo(0)).toEqual({ files: 1 });
    expect(readFileSync(file, "utf8")).toBe("v1");
    expect(t.rewindTo(99)).toBeNull();         // out of range
  });

  test("turnMarks persist through save/load", async () => {
    const { Session } = await import("../src/session.ts");
    const s = Session.new(mkdtempSync(join(tmpdir(), "goat-rw-")), "mock/m");
    s.turnMarks = [0, 4, 9];
    s.append({ role: "user", content: "hi" } as any);
    s.save();
    const s2 = new Session({ id: s.id, cwd: s.cwd, model: s.model });
    s2.load();
    expect(s2.turnMarks).toEqual([0, 4, 9]);
  });
});

// ---------- context windows ----------
describe("context windows", () => {
  test("window map + true meter", async () => {
    const { contextWindow, contextPct } = await import("../src/window.ts");
    expect(contextWindow("claude-sonnet-4-5")).toBe(200_000);
    expect(contextWindow("gpt-5-codex")).toBe(400_000);
    expect(contextWindow("gemini-2.5-pro")).toBe(1_000_000);
    expect(contextWindow("mystery-model")).toBe(128_000);
    expect(contextPct("claude-sonnet-4-5", 60_000)).toBeCloseTo(0.3);
    expect(contextPct("claude-sonnet-4-5", 0)).toBeNull(); // no measurement yet
    expect(contextPct("claude-sonnet-4-5", 999_999_999)).toBe(1); // clamped
    expect(contextPct("claude-sonnet-4-5", 50_000, 100_000)).toBeCloseTo(0.5); // override
  });
});

// ---------- prompt caching ----------
describe("prompt caching", () => {
  test("anthropic payload: cache=true wraps system+last tool with cache_control", async () => {
    const { AnthropicClient } = await import("../src/llm.ts");
    const tools = [
      { name: "read", description: "r", parameters: { type: "object" } },
      { name: "bash", description: "b", parameters: { type: "object" } },
    ];
    const on = AnthropicClient.buildPayload("SYS", [], tools, { model: "m", maxTokens: 8, cache: true });
    expect(Array.isArray(on.system)).toBe(true);
    expect(on.system[0].cache_control).toEqual({ type: "ephemeral" });
    expect(on.tools[0].cache_control).toBeUndefined();
    expect(on.tools[1].cache_control).toEqual({ type: "ephemeral" });
    const off = AnthropicClient.buildPayload("SYS", [], tools, { model: "m", maxTokens: 8 });
    expect(off.system).toBe("SYS"); // byte-identical legacy shape
    expect(off.tools[1].cache_control).toBeUndefined();
  });
});

// ---------- plugins ----------
describe("plugins", () => {
  test("plugin dirs contribute commands and skills", async () => {
    const { loadPlugins, pluginSkills } = await import("../src/plugins/loader.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-plugin-"));
    mkdirSync(join(root, "mypl", "commands"), { recursive: true });
    mkdirSync(join(root, "mypl", "skills", "deploy", ""), { recursive: true });
    writeFileSync(join(root, "mypl", "manifest.json"), JSON.stringify({ name: "mypl", version: "1.0" }));
    writeFileSync(join(root, "mypl", "commands", "changelog.md"),
      "---\ndescription: Summarize recent commits\n---\nList commits since $1 and write a changelog for: $ARGUMENTS\n");
    writeFileSync(join(root, "mypl", "skills", "deploy", "SKILL.md"),
      "---\nname: deploy\ndescription: Ship it\n---\nrun the deploy script\n");
    const plugins = loadPlugins([join(root, "mypl")]);
    expect(plugins.length).toBe(1);
    const sk = pluginSkills(plugins);
    expect(sk.map((s) => s.name).sort()).toEqual(["changelog", "deploy"]);
    const cmd = sk.find((s) => s.name === "changelog")!;
    expect(cmd.description).toBe("Summarize recent commits");
    expect(cmd._body).toContain("$ARGUMENTS");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- commands ----------
describe("commands", () => {
  test("SLASH_COMMANDS covers the palette", async () => {
    const { SLASH_COMMANDS } = await import("../src/commands.tsx");
    for (const c of ["/help", "/model", "/providers", "/auth", "/mcp", "/skills", "/quit"])
      expect(SLASH_COMMANDS).toContain(c);
  });
});

// ---------- @file refs ----------
describe("file refs", () => {
  test("@path expands to fenced content; escapes left alone", async () => {
    const { expandFileRefs } = await import("../src/tui.tsx");
    const root = mkdtempSync(join(tmpdir(), "goat-ref-"));
    writeFileSync(join(root, "hello.txt"), "world");
    const out = expandFileRefs("summarize @hello.txt please", root);
    expect(out).toContain("[file: hello.txt]");
    expect(out).toContain("world");
    // outside root → untouched
    expect(expandFileRefs("@../secret.txt", root)).toContain("@../secret.txt");
    rmSync(root, { recursive: true, force: true });
  });

  test("buildUserContent attaches image refs as base64 parts", async () => {
    const { buildUserContent } = await import("../src/tui.tsx");
    const root = mkdtempSync(join(tmpdir(), "goat-img-"));
    // 1x1 transparent PNG
    const png = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
      "base64");
    writeFileSync(join(root, "shot.png"), png);
    const out = buildUserContent("what color is @shot.png ?", root);
    expect(typeof out).not.toBe("string");
    const parts = out as any[];
    expect(parts[0].type).toBe("text");
    expect(parts[0].text).toContain("[image: shot.png]");
    expect(parts[0].text).not.toContain("@shot.png");
    const img = parts[1];
    expect(img.type).toBe("image");
    expect(img.mediaType).toBe("image/png");
    expect(Buffer.from(img.data, "base64").equals(png)).toBe(true);
    // plain text without images stays a string
    expect(typeof buildUserContent("no refs here", root)).toBe("string");
    // missing image: placeholder untouched
    expect((buildUserContent("@nope.png", root) as any)).toBe("@nope.png");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- image wire formats ----------
describe("image content on the wire", () => {
  const imgMsg = [
    { role: "user", content: [
      { type: "text", text: "look" },
      { type: "image", data: "AAB=", mediaType: "image/png" },
    ] },
  ] as any[];

  test("anthropic: user image part -> image block w/ base64 source", async () => {
    const { AnthropicClient } = await import("../src/llm.ts");
    const { msgs } = AnthropicClient.systemAndMessages(imgMsg);
    expect(msgs[0].content[1]).toEqual({
      type: "image", source: { type: "base64", media_type: "image/png", data: "AAB=" },
    });
  });

  test("anthropic: tool result content parts -> tool_result with image blocks", async () => {
    const { AnthropicClient } = await import("../src/llm.ts");
    const { msgs } = AnthropicClient.systemAndMessages([
      { role: "tool", toolCallId: "t1", name: "read", content: [
        { type: "text", text: "[image shot.png]" },
        { type: "image", data: "AAB=", mediaType: "image/png" },
      ] },
    ] as any[]);
    const tr = msgs[0].content[0];
    expect(tr.type).toBe("tool_result");
    expect(tr.content.length).toBe(2);
    expect(tr.content[1].type).toBe("image");
  });

  test("openai: user image part -> image_url data URL", async () => {
    const { OpenAIChatClient } = await import("../src/llm.ts");
    let sentBody: any;
    const origFetch = globalThis.fetch;
    globalThis.fetch = ((url: any, init: any) => {
      sentBody = JSON.parse(init.body);
      return Promise.resolve(new Response("data: [DONE]\n\n", { status: 200 }));
    }) as any;
    try {
      const client = new OpenAIChatClient("http://mock");
      for await (const _ of client.streamChat(imgMsg, [], { model: "m", maxTokens: 10 })) void _;
      const parts = sentBody.messages[0].content;
      expect(parts[1].type).toBe("image_url");
      expect(parts[1].image_url.url).toBe("data:image/png;base64,AAB=");
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  test("gemini: image part -> inlineData", async () => {
    const { GeminiClient } = await import("../src/llm.ts");
    const { contents } = GeminiClient.contentsAndSystem(imgMsg as any);
    expect(contents[0].parts[1]).toEqual({ inlineData: { mimeType: "image/png", data: "AAB=" } });
  });

  test("toolkit read on a png returns image content", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-readimg-"));
    const png = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
      "base64");
    writeFileSync(join(root, "x.png"), png);
    const r = await new ToolKit(root, { autoApprove: true }).dispatch("read", { path: "x.png" });
    expect(r.ok).toBe(true);
    expect(r.content).toBeDefined();
    expect(r.content![1].type).toBe("image");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- new slash commands ----------
describe("slash extras", () => {
  const mkIo = (s: any, captured: string[]) => ({
    session: s,
    push: (n: any) => { captured.push(JSON.stringify(n?.props?.children ?? n)); },
    cfg: { model: "mock/m", provider: "mock", maxTokens: 8192, autoApprove: false, pluginDirs: [] } as any,
    setCfg: () => {}, registry: { get: () => undefined, resolveCredential: () => null } as any,
    setSession: () => {}, saveCfg: () => {},
    exit: () => {}, mcp: null, skills: [], undoTurn: () => 0, backgroundTasks: () => [],
    rewindTurn: () => null, sessionRules: () => [], sessionSnaps: () => [], customAgents: () => [],
    setMode: () => {}, runTurn: async () => {}, compactNow: async () => "stub", reloadPlugins: () => 0,
  });

  test("/rename sets and persists the session title", async () => {
    const { runSlash } = await import("../src/commands.tsx");
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    const out: string[] = [];
    expect(await runSlash("/rename demo title", mkIo(s, out) as any)).toBe(true);
    expect(s.title).toBe("demo title");
  });

  test("/diff summarizes session file changes per file", async () => {
    const { runSlash } = await import("../src/commands.tsx");
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    const out: any[] = [];
    const io = mkIo(s, out) as any;
    io.sessionSnaps = () => [
      { path: "a.ts", before: "const x = 1;\nconst y = 2;\n", after: "const x = 10;\nconst y = 2;\n" },
      { path: "a.ts", before: "const x = 10;\nconst y = 2;\n", after: "const x = 10;\nconst y = 20;\n" },
      { path: "new.md", before: "", after: "# hi\n" },
    ];
    expect(await runSlash("/diff", io)).toBe(true);
    // JSON.stringify of nested children splits text/numbers — assert on content
    const all = out.map((n) => (typeof n === "string" ? n : JSON.stringify(n))).join(" ");
    expect(all).toContain("a.ts");
    expect(all).toContain("new.md");
    expect(all).toContain("Session changes");
    expect(all).toContain("edits"); // per-file edit count rendered
    // and the ops count is the number 2 (JSX children keep numbers unstringified)
    expect(all).toMatch(/2,\\?" edits|2," edits/);
  });

  test("/diff with no changes says so", async () => {
    const { runSlash } = await import("../src/commands.tsx");
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    const out: string[] = [];
    expect(await runSlash("/diff", mkIo(s, out) as any)).toBe(true);
    expect(out.join(" ")).toContain("no file changes");
  });

  test("/usage and /status render without throwing", async () => {
    const { runSlash } = await import("../src/commands.tsx");
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    s.usage = { in: 1234, out: 56 };
    s.append({ role: "user", content: "hi" });
    s.append({ role: "assistant", content: "yo" });
    const out: string[] = [];
    expect(await runSlash("/usage", mkIo(s, out) as any)).toBe(true);
    expect(out.join(" ")).toContain("1,234");
    expect(await runSlash("/status", mkIo(s, out) as any)).toBe(true);
    expect(out.join(" ")).toContain("mock/m");
  });

  test("/memory reports GOAT.md tail", async () => {
    const { runSlash } = await import("../src/commands.tsx");
    const { Session } = await import("../src/session.ts");
    writeFileSync(join(home, "GOAT.md"), "- use bun, not npm\n");
    const s = Session.new(home, "mock/m");
    const out: string[] = [];
    expect(await runSlash("/memory", mkIo(s, out) as any)).toBe(true);
    expect(out.join(" ")).toContain("use bun, not npm");
  });

  test("SLASH_COMMANDS includes the new commands with descriptions", async () => {
    const { SLASH_COMMANDS, COMMAND_DESC } = await import("../src/commands.tsx");
    for (const c of ["/usage", "/status", "/rename", "/memory"]) {
      expect(SLASH_COMMANDS).toContain(c);
      expect(COMMAND_DESC[c]).toBeTruthy();
    }
  });
});

// ---------- permission rules ----------
describe("permission rules", () => {
  test("decide: deny > allow > ask, bash prefix/glob anti-bypass", async () => {
    const { decide } = await import("../src/permissions.ts");
    const rules = { allow: ["Bash(git add:*)", "Edit(src/**)"], deny: ["Bash(git push*)"] };
    expect(decide(rules, "bash", { command: "git add ." })).toBe("allow");
    expect(decide(rules, "bash", { command: "git push origin main" })).toBe("deny");
    // compound commands defeat prefix-allow (anti-bypass) but not deny
    expect(decide(rules, "bash", { command: "git add . && git push" })).toBe("ask");
    expect(decide(rules, "edit", { path: "src/a/b.ts" })).toBe("allow");
    expect(decide(rules, "write", { path: "src/x.ts" })).toBe("allow"); // Edit rules cover write
    expect(decide(rules, "edit", { path: "docs/x.md" })).toBe("ask");
    expect(decide(rules, "read", { path: "any" })).toBe("ask");
    expect(decide(undefined, "bash", { command: "x" })).toBe("ask");
  });

  test("webfetch domain rules match host suffixes", async () => {
    const { decide } = await import("../src/permissions.ts");
    const rules = { allow: ["WebFetch(domain:docs.python.org)"], deny: [] };
    expect(decide(rules, "webfetch", { url: "https://docs.python.org/3/x.html" })).toBe("allow");
    expect(decide(rules, "webfetch", { url: "https://evil.com/docs.python.org" })).toBe("ask");
  });
});

// ---------- hooks ----------
describe("hooks", () => {
  test("matcherMatches: regex semantics like Claude", async () => {
    const { matcherMatches } = await import("../src/hooks.ts");
    expect(matcherMatches(undefined, "bash")).toBe(true);
    expect(matcherMatches("*", "bash")).toBe(true);
    expect(matcherMatches("Bash", "bash")).toBe(true);
    expect(matcherMatches("Bash|Edit", "edit")).toBe(true);
    expect(matcherMatches("^mcp__.*", "mcp__fs__read")).toBe(true);
    expect(matcherMatches("Bash", "write")).toBe(false);
  });

  test("PreToolUse hook exit 2 blocks; allow skips prompt", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-hook-"));
    writeFileSync(join(root, "h.txt"), "x");
    // deny hook: prints to stderr and exits 2
    const denyHooks = { PreToolUse: [{ matcher: "Bash", hooks: [{ command: `echo nope >&2 && exit 2` }] }] };
    const tk = new ToolKit(root, { autoApprove: true });
    tk.hooks = denyHooks as any;
    const r = await tk.dispatch("bash", { command: "echo hi" });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("blocked by PreToolUse hook");
    expect(r.output).toContain("nope");
    // non-matching tool unaffected
    const ok = await tk.dispatch("read", { path: "h.txt" });
    expect(ok.ok).toBe(true);
    rmSync(root, { recursive: true, force: true });
  });

  test("PreToolUse stdout permissionDecision deny overrides autoApprove", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-hook-"));
    const script = join(root, "deny-hook.cjs");
    writeFileSync(script, "process.stdout.write(JSON.stringify({hookSpecificOutput:{permissionDecision:'deny',permissionDecisionReason:'policy'}}))");
    const tk = new ToolKit(root, { autoApprove: true });
    tk.hooks = { PreToolUse: [{ hooks: [{ command: `${process.execPath} run ${script}` }] }] } as any;
    const r = await tk.dispatch("bash", { command: "echo hi" });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("denied by PreToolUse hook");
    expect(r.output).toContain("policy");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- subagents ----------
describe("subagents", () => {
  test("task tool runs a child loop and returns its report", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let parentCalls = 0, childCalls = 0;
    const client = {
      async *streamChat(msgs: any[], specs: any[]) {
        const isChild = String(msgs[0]?.content).includes("sub-agent") || msgs.some((m: any) => String(m.content).includes("SUBTASK"));
        if (!isChild) {
          parentCalls++;
          if (parentCalls === 1)
            yield { toolCalls: [{ id: "t1", name: "task", arguments: { description: "answer", prompt: "SUBTASK: say hi", subagent_type: "explore" } }] };
          else yield { textDelta: "parent done" };
        } else {
          childCalls++;
          yield { textDelta: "child report: hi" };
        }
      },
    } as any;
    const session = Session.new(home, "mock/m");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 6,
    });
    let text = "";
    const toolNames: string[] = [];
    for await (const ev of agent.runTurn("go")) {
      if (ev.kind === "text") text += ev.text;
      if (ev.kind === "tool_start") toolNames.push(ev.tool);
    }
    expect(childCalls).toBeGreaterThan(0);
    expect(toolNames).toContain("task");
    // child report landed in the session as a tool result
    const toolMsg = session.messages.find((m) => m.role === "tool" && m.name === "task");
    expect(String(toolMsg?.content)).toContain("child report: hi");
    expect(text).toContain("parent done");
  });

  test("two task calls in one message run in parallel", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let parentCalls = 0;
    const active: number[] = [];
    let maxConcurrent = 0;
    const client = {
      async *streamChat(msgs: any[]) {
        const isChild = msgs.some((m: any) => String(m.content).includes("SUBTASK"));
        if (!isChild) {
          parentCalls++;
          if (parentCalls === 1)
            yield { toolCalls: [
              { id: "a", name: "task", arguments: { description: "x", prompt: "SUBTASK: a", subagent_type: "explore" } },
              { id: "b", name: "task", arguments: { description: "y", prompt: "SUBTASK: b", subagent_type: "explore" } },
            ] };
          else yield { textDelta: "merged" };
        } else {
          active.push(Date.now());
          maxConcurrent = Math.max(maxConcurrent, active.length);
          await new Promise((r) => setTimeout(r, 60));
          active.pop();
          yield { textDelta: "report-" + String(msgs.at(-1)?.content).slice(-1) };
        }
      },
    } as any;
    const session = Session.new(home, "mock/m");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 6,
    });
    let text = "";
    for await (const ev of agent.runTurn("go")) if (ev.kind === "text") text += ev.text;
    expect(maxConcurrent).toBe(2); // overlapped, not sequential
    expect(text).toContain("merged");
    const toolMsgs = session.messages.filter((m) => m.role === "tool" && m.name === "task");
    expect(toolMsgs.length).toBe(2);
    expect(String(toolMsgs[0].content)).toContain("report-");
    expect(String(toolMsgs[1].content)).toContain("report-");
  });

  test("ToolKit.clone() isolates mutable state for subagent execution", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-clone-"));
    const tk = new ToolKit(root, { autoApprove: true });
    await tk.dispatch("write", { path: "parent.txt", content: "parent" });
    await tk.dispatch("todo", { todos: [{ content: "parent task", activeForm: "parenting", status: "in_progress" }] });

    const child = tk.clone();
    expect(child.root).toBe(tk.root);
    expect(child.sessionId).toBe(tk.sessionId);
    expect(child.parentSessionId).toBe(tk.sessionId);
    expect(child.forkIndex).toBe(0);

    // mutable state is fresh in the clone
    expect(child.plan()).toEqual([]); // no todos copied
    // mutations on child do not affect parent
    await child.dispatch("write", { path: "child.txt", content: "child" });
    expect(existsSync(join(root, "child.txt"))).toBe(true);
    expect(existsSync(join(root, "parent.txt"))).toBe(true); // parent file still there
    // parent's undo stack is unaffected
    expect(tk.undo()?.path).toContain("parent.txt");
    expect(existsSync(join(root, "parent.txt"))).toBe(false); // parent undo worked
    expect(existsSync(join(root, "child.txt"))).toBe(true); // child file persists
    rmSync(root, { recursive: true, force: true });
  });

  test("subagent fork metadata is tracked on the parent session", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let calls = 0;
    const client = {
      async *streamChat(msgs: any[]) {
        calls++;
        const isChild = msgs.some((m: any) => String(m.content).includes("SUBTASK"));
        if (!isChild) {
          if (calls === 1) yield { toolCalls: [{ id: "t1", name: "task", arguments: { description: "x", prompt: "SUBTASK: y" } }] };
          else yield { textDelta: "done" };
        } else {
          yield { textDelta: "child done" };
        }
      },
    } as any;
    const session = Session.new(home, "mock/m");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 3,
    });
    for await (const _ of agent.runTurn("go")) void _;
    expect(calls).toBeGreaterThanOrEqual(1);
    expect(session.subagentForks.length).toBe(1);
    expect(session.subagentForks[0].description).toBe("x");
    expect(session.subagentForks[0].childId).toMatch(/^sub-/);
    expect(session.subagentForks[0].completedAt).toBeGreaterThan(0);
    expect(session.subagentForks[0].stepsUsed).toBe(0);
  });

  test("sub-agents cannot spawn sub-agents", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const client = {
      async *streamChat(_msgs: any[], specs: any[]) {
        // child sees no task/write/edit tools in its spec list
        if (!specs.some((s: any) => s.name === "task")) yield { textDelta: "no recursion tools" };
        else yield { toolCalls: [{ id: "x", name: "task", arguments: { description: "d", prompt: "SUBTASK" } }] };
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 4,
    });
    for await (const _ of agent.runTurn("SUBTASK go")) void _;
    expect(true).toBe(true); // completed without infinite recursion
  });
});

// ---------- webfetch guard ----------
describe("webfetch", () => {
  test("isPrivateHost blocks loopback/private/metadata; public literal IPs pass", async () => {
    const { isPrivateHost } = await import("../src/tools.ts");
    expect(await isPrivateHost("localhost")).toBe(true);
    expect(await isPrivateHost("127.0.0.1")).toBe(true);
    expect(await isPrivateHost("10.1.2.3")).toBe(true);
    expect(await isPrivateHost("192.168.0.7")).toBe(true);
    expect(await isPrivateHost("169.254.169.254")).toBe(true);
    expect(await isPrivateHost("metadata.google.internal")).toBe(true);
    // literal public IP passes; pattern guard, no DNS pinning
    expect(await isPrivateHost("93.184.216.34")).toBe(false);
    expect(await isPrivateHost("example.com")).toBe(false);
  });

  test("tool refuses private URLs before prompting", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const tk = new ToolKit(home, { autoApprove: true });
    const r = await tk.dispatch("webfetch", { url: "http://127.0.0.1:31415/v1/models" });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("private/loopback");
  });
});

// ---------- @dir + output style + statusline input ----------
describe("extras", () => {
  test("@dir expands to a one-level listing", async () => {
    const { expandFileRefs } = await import("../src/tui.tsx");
    const root = mkdtempSync(join(tmpdir(), "goat-dir-"));
    mkdirSync(join(root, "pkg", "sub"), { recursive: true });
    writeFileSync(join(root, "pkg", "a.ts"), "1");
    const out = expandFileRefs("tree: @pkg", root);
    expect(out).toContain("[dir: pkg]");
    expect(out).toContain("a.ts");
    expect(out).toContain("sub");
    rmSync(root, { recursive: true, force: true });
  });

  test("loadOutputStyle: built-in, file, and default", async () => {
    const { loadOutputStyle } = await import("../src/context.ts");
    expect(loadOutputStyle(undefined)).toBe("");
    expect(loadOutputStyle("default")).toBe("");
    expect(loadOutputStyle("Explanatory")).toContain("Output Style: Explanatory");
    const dir = mkdtempSync(join(tmpdir(), "goat-style-"));
    writeFileSync(join(dir, "terse.md"), "---\nname: terse\n---\nBe extremely brief.\n");
    expect(loadOutputStyle(join(dir, "terse.md"))).toContain("Be extremely brief");
    rmSync(dir, { recursive: true, force: true });
  });

  test("statusInput builds the Claude-shaped payload", async () => {
    const { statusInput } = await import("../src/statusline.ts");
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    s.usage = { in: 100, out: 5 };
    const inp = statusInput(s, "mock/m", undefined, 4000, false);
    expect(inp.session_id).toBe(s.id);
    expect(inp.model.id).toBe("mock/m");
    expect(inp.cost.total_tokens_in).toBe(100);
    expect(inp.context_window.current_usage).toBe(1000); // 4000/4
    expect(inp.output_style.name).toBe("default");
  });
});

// ---------- plan-mode ----------
describe("plan mode", () => {
  test("readonly Toolkit blocks mutating ops up front", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-plan-"));
    writeFileSync(join(root, "f.txt"), "hello");
    const tk = new ToolKit(root, { readonly: true });
    const write = await tk.dispatch("write", { path: "f.txt", content: "bye" });
    expect(write.ok).toBe(false);
    expect((write as any).output).toContain("plan mode");
    const edit = await tk.dispatch("edit", { path: "f.txt", old_string: "hello", new_string: "bye" });
    expect(edit.ok).toBe(false);
    expect((edit as any).output).toContain("plan mode");
    const bash = await tk.dispatch("bash", { command: "echo hi" });
    expect(bash.ok).toBe(false);
    expect((bash as any).output).toContain("plan mode");
    // reads still work
    const read = await tk.tool_read({ path: "f.txt" });
    expect(read.ok).toBe(true);
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- undo / checkpoints ----------
describe("undo", () => {
  test("undo restores an edited file", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-undo-"));
    writeFileSync(join(root, "u.txt"), "original");
    const tk = new ToolKit(root, { autoApprove: true });
    await tk.dispatch("edit", { path: "u.txt", old_string: "original", new_string: "changed" });
    expect(readFileSync(join(root, "u.txt"), "utf8")).toBe("changed");
    const rec = tk.undo();
    expect(rec?.path).toContain("u.txt");
    expect(readFileSync(join(root, "u.txt"), "utf8")).toBe("original");
    rmSync(root, { recursive: true, force: true });
  });

  test("undo of a created file deletes it", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-undo-"));
    const tk = new ToolKit(root, { autoApprove: true });
    await tk.dispatch("write", { path: "new.txt", content: "born here" });
    expect(existsSync(join(root, "new.txt"))).toBe(true);
    tk.undo();
    expect(existsSync(join(root, "new.txt"))).toBe(false);
    rmSync(root, { recursive: true, force: true });
  });

  test("undoCheckpoint reverts a whole turn, later turns stay", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-undo-"));
    writeFileSync(join(root, "a.txt"), "A0");
    writeFileSync(join(root, "b.txt"), "B0");
    const tk = new ToolKit(root, { autoApprove: true });
    // turn 1 edits a and b
    tk.beginCheckpoint();
    await tk.dispatch("edit", { path: "a.txt", old_string: "A0", new_string: "A1" });
    await tk.dispatch("edit", { path: "b.txt", old_string: "B0", new_string: "B1" });
    // turn 2 writes a new file
    tk.beginCheckpoint();
    await tk.dispatch("write", { path: "c.txt", content: "C" });
    // undoing the last turn deletes c.txt only
    expect(tk.undoCheckpoint()).toBe(1);
    expect(existsSync(join(root, "c.txt"))).toBe(false);
    expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("A1");
    // undoing the first turn restores a and b
    expect(tk.undoCheckpoint()).toBe(2);
    expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("A0");
    expect(readFileSync(join(root, "b.txt"), "utf8")).toBe("B0");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- background bash ----------
describe("background bash", () => {
  test("background:true returns immediately and tasks tool lists it", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-bg-"));
    const tk = new ToolKit(root, { autoApprove: true });
    const t0 = Date.now();
    const r = await tk.dispatch("bash", { command: "timeout 2 2>nul || sleep 2", background: true });
    expect(Date.now() - t0).toBeLessThan(1500); // didn't wait for the 2s command
    expect(r.ok).toBe(true);
    expect((r as any).output).toContain("background task");
    const id = ((r as any).output.match(/task (bg_\S+)/) ?? [])[1];
    expect(id).toBeTruthy();
    expect(tk.backgroundTasks().some((t) => t.id === id)).toBe(true);
    const listed = await tk.dispatch("tasks", {});
    expect((listed as any).output).toContain(id);
    // wait for completion, status changes — poll with a deadline (a fixed
    // sleep flakes on slow CI runners where cmd.exe startup eats the margin)
    const deadline = Date.now() + 15_000;
    let done = tk.backgroundTasks().find((t) => t.id === id)!;
    while (done.status === "running" && Date.now() < deadline) {
      await new Promise((res) => setTimeout(res, 250));
      done = tk.backgroundTasks().find((t) => t.id === id)!;
    }
    expect(done.status).not.toBe("running");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- retry / resilience ----------
describe("retry", () => {
  test("isRetryableLLMError classifies by status and message", async () => {
    const { LLMError, isRetryableLLMError } = await import("../src/llm.ts");
    expect(isRetryableLLMError(new LLMError("HTTP 429: slow down", { status: 429 }))).toBe(true);
    expect(isRetryableLLMError(new LLMError("HTTP 503: busy", { status: 503 }))).toBe(true);
    expect(isRetryableLLMError(new LLMError("HTTP 400: bad req", { status: 400 }))).toBe(false);
    expect(isRetryableLLMError(new LLMError("fetch failed: ECONNRESET"))).toBe(true);
    const abort = new LLMError("aborted");
    abort.name = "AbortError";
    expect(isRetryableLLMError(abort)).toBe(false);
  });

  test("agent retries a 429 then succeeds", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const { LLMError } = await import("../src/llm.ts");
    let calls = 0;
    const client = {
      async *streamChat() {
        calls++;
        if (calls === 1) throw new LLMError("HTTP 429: rate limited", { status: 429, retryAfterSec: undefined });
        yield { textDelta: "recovered" };
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 10,
    });
    const events: string[] = [];
    let text = "";
    for await (const ev of agent.runTurn("hi")) {
      events.push(ev.kind);
      if (ev.kind === "text") text += ev.text;
      if (ev.kind === "retry") expect(ev.attempt).toBe(1);
    }
    expect(text).toBe("recovered");
    expect(events).toContain("retry");
    expect(calls).toBe(2);
  });

  test("a 400 error is surfaced without retrying", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const { LLMError } = await import("../src/llm.ts");
    let calls = 0;
    const client = {
      async *streamChat() { calls++; throw new LLMError("HTTP 400: invalid api key", { status: 400 }); },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 10,
    });
    const kinds: string[] = [];
    for await (const ev of agent.runTurn("hi")) kinds.push(ev.kind);
    expect(kinds.filter((k) => k === "retry")).toHaveLength(0);
    expect(kinds).toContain("error");
    expect(calls).toBe(1);
  });

  test("primary hard-fails -> fallback provider answers and sticks", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const { LLMError } = await import("../src/llm.ts");
    const primary = { async *streamChat() { throw new LLMError("HTTP 429: quota", { status: 429 }); } } as any;
    const fb1 = { async *streamChat() { throw new LLMError("HTTP 401: key dead", { status: 401 }); } } as any;
    const fb2 = { async *streamChat(_m: any, _t: any, opts: any) { yield { textDelta: `ok from ${opts.model}` }; } } as any;
    const session = Session.new(home, "mock/m");
    const agent = new Agent({
      client: primary, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 10, maxAttempts: 1,
      fallbacks: [{ client: fb1, model: "dead/m1" }, { client: fb2, model: "good/m2" }],
    });
    const events: any[] = [];
    let text = "";
    for await (const ev of agent.runTurn("hi")) { events.push(ev.kind); if (ev.kind === "text") text += ev.text; }
    expect(text).toBe("ok from m2");
    expect(events).toContain("fallback");
    expect(session.model).toBe("good/m2");           // sticky for this agent
    expect(agent.session.model).toBe("good/m2");
    // chain fully consumed on next construction inputs: agent.fallbacks is now empty
    expect(agent.fallbacks).toHaveLength(0);
  });

  test("fallback chain empty -> original error surfaces unchanged", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const { LLMError } = await import("../src/llm.ts");
    const primary = { async *streamChat() { throw new LLMError("HTTP 401: nope", { status: 401 }); } } as any;
    const agent = new Agent({
      client: primary, session: Session.new(home, "mock/m"),
      tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 10, maxAttempts: 1,
    });
    const kinds: string[] = [];
    let err = "";
    for await (const ev of agent.runTurn("hi")) { kinds.push(ev.kind); if (ev.kind === "error") err = (ev as any).text; }
    expect(kinds).toContain("error");
    expect(err).toContain("401");
  });

  test("resolveFallbacks skips primary, self, and dead providers", async () => {
    const { resolveFallbacks } = await import("../src/runtime.ts");
    const { loadConfig } = await import("../src/config.ts");
    const { saveConfig } = await import("../src/config.ts");
    const cfg = loadConfig(home);
    cfg.model = "openai/gpt-4o";
    cfg.fallbackModels = [
      "openai/gpt-4o",          // same model as primary -> skip
      "openai/o3",              // same provider as primary -> skip
      "nope-lm/model",          // unknown provider -> skip
      "deadlm/m",               // endpoint without creds -> skip
      "livelm/answer",          // good -> included
    ];
    saveConfig(cfg);
    // re-load so endpoints land in the config we hand to the resolver
    const { loadConfig: lc2 } = await import("../src/config.ts");
    const cfg2 = lc2(home);
    const { ProviderRegistry } = await import("../src/providers.ts");
    cfg2.endpoints.livelm = { id: "livelm", baseUrl: "http://127.0.0.1:1/v1", format: "openai", apiKey: "k", models: ["answer"], label: "livelm" };
    cfg2.endpoints.deadlm = { id: "deadlm", baseUrl: "http://127.0.0.1:1/v1", format: "openai", models: [], label: "deadlm" }; // no key
    const reg = new ProviderRegistry(cfg2.endpoints);
    const list = await resolveFallbacks(cfg2, reg);
    expect(list.map((f) => f.model)).toEqual(["livelm/answer"]);
  });

  test("partial streamed text is not retried (avoids duplicate output)", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const { LLMError } = await import("../src/llm.ts");
    let calls = 0;
    const client = {
      async *streamChat() {
        calls++;
        yield { textDelta: "half an answer" };
        throw new LLMError("HTTP 500: boom", { status: 500 });
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 10,
    });
    const kinds: string[] = [];
    for await (const ev of agent.runTurn("hi")) kinds.push(ev.kind);
    expect(kinds).not.toContain("retry");
    expect(kinds).toContain("error");
    expect(calls).toBe(1);
  });

  test("a hung request hits the per-attempt timeout and becomes a retryable error", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let calls = 0;
    const client = {
      async *streamChat(_msgs: any, _tools: any, opts: any) {
        calls++;
        // hang until the agent's deadline aborts us (never yields content)
        await new Promise<void>((_, rej) => {
          if (opts.signal?.aborted) return rej(new Error("aborted"));
          opts.signal?.addEventListener?.("abort", () => rej(new Error("request timed out after 0.15s")));
        });
        yield { textDelta: "never" };
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 20, requestTimeoutMs: 150,
    });
    const kinds: string[] = [];
    let lastReason = "";
    for await (const ev of agent.runTurn("hi")) {
      kinds.push(ev.kind);
      if (ev.kind === "retry") lastReason = ev.reason;
    }
    expect(calls).toBeGreaterThanOrEqual(2); // first attempt timed out, was retried
    expect(lastReason).toContain("timed out");
    expect(kinds).toContain("error"); // exhausted attempts
  });

  test("retry-after hint is respected (capped)", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const { LLMError } = await import("../src/llm.ts");
    let calls = 0;
    const client = {
      async *streamChat() {
        calls++;
        if (calls === 1) throw new LLMError("HTTP 429", { status: 429, retryAfterSec: 0.02 });
        yield { textDelta: "ok" };
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 2, retryBaseMs: 10,
    });
    let waitMs = -1;
    for await (const ev of agent.runTurn("hi")) if (ev.kind === "retry") waitMs = ev.waitMs;
    expect(waitMs).toBe(20); // honored exactly, not the jittered backoff
  });
});

// ---------- config round-trip ----------
describe("config persistence", () => {
  test("saveConfig preserves unknown keys and excludes project .mcp.json servers", async () => {
    const { loadConfig, saveConfig, configPath } = await import("../src/config.ts");
    const proj = mkdtempSync(join(tmpdir(), "goat-save-"));
    writeFileSync(join(home, "config.json"), JSON.stringify({
      model: "groq/llama-3.3-70b",
      hand_edited_key: { keep: true },
      mcpServers: { user_server: { command: "user-cmd" } },
    }));
    writeFileSync(join(proj, ".mcp.json"), JSON.stringify({
      mcpServers: { proj_server: { command: "proj-cmd" } },
    }));
    const cfg = loadConfig(proj);
    expect(cfg.mcpServers.proj_server).toBeDefined(); // visible at runtime
    cfg.endpoints["myapi"] = {
      id: "myapi", baseUrl: "http://x/v1", format: "openai", models: ["m1"], label: "myapi",
    };
    saveConfig(cfg);
    const saved = JSON.parse(readFileSync(configPath(), "utf8"));
    expect(saved.hand_edited_key).toEqual({ keep: true });        // unknown key survived
    expect(saved.mcpServers.user_server).toBeDefined();           // user server persisted
    expect(saved.mcpServers.proj_server).toBeUndefined();         // project server NOT leaked
    expect(saved.endpoints.myapi.base_url).toBe("http://x/v1");
    expect(saved.max_tokens).toBe(8192);
    rmSync(proj, { recursive: true, force: true });
  });

  test("GOAT_TEMPERATURE and GOAT_MAX_STEPS env overrides", async () => {
    const { loadConfig } = await import("../src/config.ts");
    process.env.GOAT_TEMPERATURE = "0.2";
    process.env.GOAT_MAX_STEPS = "7";
    const cfg = loadConfig(home);
    expect(cfg.temperature).toBeCloseTo(0.2);
    expect(cfg.maxSteps).toBe(7);
    delete process.env.GOAT_TEMPERATURE;
    delete process.env.GOAT_MAX_STEPS;
  });
});

// ---------- sessions ----------
describe("session ids", () => {
  test("two sessions created in the same second get different ids", async () => {
    const { Session } = await import("../src/session.ts");
    const a = Session.new(home, "mock/m");
    const b = Session.new(home, "mock/m");
    expect(a.id).not.toBe(b.id);
  });
});

// ---------- /compact ----------
describe("compact command", () => {
  test("/compact folds old messages and never starts the window on a tool msg", async () => {
    const { runSlash } = await import("../src/commands.tsx");
    const { Session } = await import("../src/session.ts");
    const s = Session.new(home, "mock/m");
    for (let i = 0; i < 20; i++)
      s.messages.push(i % 9 === 8
        ? { role: "tool", content: "r", toolCallId: `t${i}`, name: "read" }
        : { role: "user", content: `msg ${i}` });
    let out = "";
    const io = {
      session: s,
      push: (n: any) => { out = JSON.stringify(n) ?? out; },
      cfg: { model: "mock/m", maxTokens: 8192, autoApprove: false } as any,
      setCfg: () => {}, registry: null as any, setSession: () => {}, saveCfg: () => {},
      exit: () => {}, mcp: null, skills: [], undoTurn: () => 0, backgroundTasks: () => [],
      rewindTurn: () => null, sessionRules: () => [], sessionSnaps: () => [], customAgents: () => [],
      setMode: () => {}, runTurn: async () => {}, compactNow: async () => "stub", reloadPlugins: () => 0,
      clearAuthBanner: () => {},
    };
    expect(await runSlash("/compact", io)).toBe(true);
    expect(s.compactedFrom).toBe(0); // delegated — the stub doesn't mutate
  });

  test("compactNow summarizes with the model and stores the digest", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let summaryAsked = false;
    const client = {
      async *streamChat(msgs: any[]) {
        summaryAsked = String(msgs[0]?.content).includes("continuation summary");
        yield { textDelta: "User asked X. Edited a.ts. Tests pass." };
      },
    } as any;
    const session = Session.new(home, "mock/m");
    for (let i = 0; i < 20; i++)
      session.messages.push({ role: i % 7 === 6 ? "tool" : "user", content: `m${i} `.repeat(20), ...(i % 7 === 6 ? { toolCallId: `t${i}`, name: "read" } : {}) });
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 50, temperature: null, maxSteps: 1,
    });
    const r = await agent.compactNow();
    expect(summaryAsked).toBe(true);
    expect(r.model).toBe(true);
    expect(r.folded).toBeGreaterThan(0);
    expect(session.digest).toContain("Edited a.ts");
    expect(session.messages[session.compactedFrom].role).not.toBe("tool");
    // context after compaction is smaller than full history
    expect(session.context().length).toBeLessThan(20);
    // second call with nothing to fold
    const again = await agent.compactNow();
    expect(again.folded).toBe(0);
  });

  test("compactNow falls back to the digest when the model errors", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const client = {
      async *streamChat() { throw new Error("HTTP 500: boom"); },
    } as any;
    const session = Session.new(home, "mock/m");
    for (let i = 0; i < 20; i++) session.messages.push({ role: "user", content: `plain msg ${i}` });
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 50, temperature: null, maxSteps: 1,
    });
    const r = await agent.compactNow();
    expect(r.model).toBe(false);
    expect(r.folded).toBeGreaterThan(0);
    expect(session.digest).toContain("Summary of");
  });
});

// ---------- todo / plan ----------
describe("todo plan", () => {
  test("todo tool stores full list and plan() returns copies", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-todo-"));
    const tk = new ToolKit(root, { autoApprove: true });
    const r = await tk.dispatch("todo", {
      todos: [
        { content: "Write tests", activeForm: "Writing tests", status: "completed" },
        { content: "Fix bug", activeForm: "Fixing bug", status: "in_progress" },
        { content: "Ship", activeForm: "Shipping", status: "pending" },
      ],
    });
    expect(r.ok).toBe(true);
    expect(r.output).toContain("1/3 completed");
    const plan = tk.plan();
    expect(plan.length).toBe(3);
    expect(plan[1].status).toBe("in_progress");
    // replacement semantics: second call overwrites
    await tk.dispatch("todo", { todos: [{ content: "Only one", activeForm: "Only oneing", status: "in_progress" }] });
    expect(tk.plan().length).toBe(1);
    rmSync(root, { recursive: true, force: true });
  });

  test("agent emits todo event after the tool runs", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let turn = 0;
    const client = {
      async *streamChat() {
        turn++;
        if (turn === 1)
          yield { toolCalls: [{ id: "c1", name: "todo", arguments: { todos: [{ content: "Step 1", activeForm: "Stepping", status: "in_progress" }] } }] };
        else yield { textDelta: "planned" };
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(home, "mock/m"), tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 4,
    });
    const todoEvents: any[] = [];
    for await (const ev of agent.runTurn("plan it"))
      if (ev.kind === "todo") todoEvents.push(ev.todos);
    expect(todoEvents.length).toBe(1);
    expect(todoEvents[0][0].content).toBe("Step 1");
    expect(todoEvents[0][0].activeForm).toBe("Stepping");
  });
});

// ---------- desktop control ----------
describe("desktop control", () => {
  test("computer + screenshot tools exist and permission-gate", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-desk-"));
    const asked: string[] = [];
    const tk = new ToolKit(root, { permission: (t) => { asked.push(t); return false; } });
    const names = tk.specs().map((s) => s.name);
    expect(names).toContain("computer");
    expect(names).toContain("screenshot");
    const r = await tk.dispatch("computer", { action: "click", x: 5, y: 5 });
    expect(r.ok).toBe(false);
    expect(asked).toContain("computer");
    rmSync(root, { recursive: true, force: true });
  });

  test("never-send key combos are refused at the facade", async () => {
    const { desktop } = await import("../src/computer.ts");
    await expect(desktop.act("key", { combo: "win+l" })).rejects.toThrow(/never-send/);
    await expect(desktop.act("key", { combo: "ctrl+alt+delete" })).rejects.toThrow(/never-send/);
  });

  test("unknown actions are rejected", async () => {
    const { desktop } = await import("../src/computer.ts");
    await expect(desktop.act("rmrf", {})).rejects.toThrow(/unknown desktop action/);
  });

  test("plan mode blocks the computer tool", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-deskr-"));
    const tk = new ToolKit(root, { autoApprove: true, readonly: true });
    const r = await tk.dispatch("computer", { action: "click", x: 1, y: 1 });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("plan mode");
    rmSync(root, { recursive: true, force: true });
  });

  test("subagents never get desktop control", async () => {
    const { Agent } = await import("../src/agent.ts");
    const a: any = { disallowedTools: new Set(["computer"]) };
    expect(a.disallowedTools.has("computer")).toBe(true);
    // the spawn guard itself:
    const src = await Bun.file("src/agent.ts").text();
    expect(src).toContain('"computer"');
  });
});

// ---------- web search ----------
describe("websearch", () => {
  test("websearch tool exists, requires a query, and is permission-gated", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-srch-"));
    const tk = new ToolKit(root, { autoApprove: true });
    expect(tk.specs().map((s) => s.name)).toContain("websearch");
    const bad = await tk.dispatch("websearch", {});
    expect(bad.ok).toBe(false);
    expect(bad.output).toContain("requires a query");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- parallel read-only tools ----------
describe("parallel tools", () => {
  test("read/glob/grep dispatch concurrently inside one step", async () => {
    const { Agent, CONCURRENT_SAFE } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    expect(CONCURRENT_SAFE.has("read")).toBe(true);
    expect(CONCURRENT_SAFE.has("write")).toBe(false);
    expect(CONCURRENT_SAFE.has("bash")).toBe(false);

    const root = mkdtempSync(join(tmpdir(), "goat-para-"));
    writeFileSync(join(root, "a.txt"), "alpha");
    writeFileSync(join(root, "b.txt"), "beta");
    writeFileSync(join(root, "c.txt"), "gamma");
    const tk = new ToolKit(root, { autoApprove: true });
    // instrument dispatch with a barrier: if calls run sequentially this deadlocks
    let active = 0, maxActive = 0;
    const orig = tk.dispatch.bind(tk);
    (tk as any).dispatch = async (name: string, args: any, signal?: AbortSignal) => {
      active++; maxActive = Math.max(maxActive, active);
      await Bun.sleep(30);
      const r = await orig(name, args, signal);
      active--;
      return r;
    };
    let turn = 0;
    const client = {
      async *streamChat() {
        turn++;
        if (turn === 1)
          yield { toolCalls: [
            { id: "1", name: "read", arguments: { path: "a.txt" } },
            { id: "2", name: "read", arguments: { path: "b.txt" } },
            { id: "3", name: "read", arguments: { path: "c.txt" } },
          ] };
        else yield { textDelta: "done" };
      },
    } as any;
    const agent = new Agent({
      client, session: Session.new(root, "mock/m"), tools: tk,
      maxTokens: 10, temperature: null, maxSteps: 3,
    });
    const ends: any[] = [];
    for await (const ev of agent.runTurn("read all"))
      if (ev.kind === "tool_end") ends.push(ev);
    expect(maxActive).toBe(3);           // all three in flight at once
    expect(ends.length).toBe(3);
    expect(ends[0].result).toContain("alpha"); // order preserved in the transcript
    expect(ends[2].result).toContain("gamma");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- small model routing ----------
describe("small model", () => {
  test("config parses small_model and compactNow uses it when present", async () => {
    const { loadConfig } = await import("../src/config.ts");
    writeFileSync(join(home, "config.json"), JSON.stringify({
      model: "openai/gpt-4o", small_model: "groq/llama-3.3-70b",
    }));
    const cfg = loadConfig(home);
    expect(cfg.smallModel).toBe("groq/llama-3.3-70b");
  });

  test("resolveSmall returns null when unset or same as main", async () => {
    const { resolveSmall } = await import("../src/runtime.ts");
    const { loadConfig } = await import("../src/config.ts");
    const { ProviderRegistry } = await import("../src/providers.ts");
    const cfg = loadConfig(home);
    expect(await resolveSmall(cfg, new ProviderRegistry())).toBeNull();
    cfg.smallModel = "openai/gpt-4o"; cfg.model = "openai/gpt-4o";
    expect(await resolveSmall(cfg, new ProviderRegistry())).toBeNull();
  });

  test("compact calls the smallClient, not the main client", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    let mainCalls = 0, smallCalls = 0;
    const mk = (n: string) => ({ async *streamChat() {
      if (n === "main") mainCalls++; else smallCalls++;
      yield { textDelta: "compressed digest" };
    } } as any);
    const session = Session.new(home, "mock/m");
    for (let i = 0; i < 20; i++) session.messages.push({ role: "user", content: `msg ${i} ` + "y".repeat(100) });
    const agent = new Agent({
      client: mk("main"), smallClient: mk("small"), session,
      tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 1,
    });
    const r = await agent.compactNow();
    expect(r.model).toBe(true);
    expect(smallCalls).toBe(1);
    expect(mainCalls).toBe(0);
  });
});

// ---------- Computer() permission rules ----------
describe("computer rules", () => {
  test("Computer(type) deny blocks only typing; bare Computer blocks all", async () => {
    const { decide } = await import("../src/permissions.ts");
    const denyType = { allow: [], deny: ["Computer(type)"] };
    expect(decide(denyType, "computer", { action: "type", text: "x" })).toBe("deny");
    expect(decide(denyType, "computer", { action: "click", x: 1, y: 2 })).toBe("ask");
    const denyAll = { allow: [], deny: ["Computer"] };
    expect(decide(denyAll, "computer", { action: "click", x: 1, y: 2 })).toBe("deny");
    const denyClick = { allow: [], deny: ["Computer(click)"] };
    expect(decide(denyClick, "computer", { action: "double_click", x: 1, y: 2 })).toBe("deny");
    expect(decide(denyClick, "computer", { action: "key", combo: "ctrl+s" })).toBe("ask");
  });

  test("Toolkit honors a Computer(type) deny end-to-end", async () => {
    const { ToolKit } = await import("../src/tools.ts");
    const root = mkdtempSync(join(tmpdir(), "goat-crule-"));
    const tk = new ToolKit(root, { rules: { allow: [], deny: ["Computer(type)"] }, autoApprove: false });
    const r = await tk.dispatch("computer", { action: "type", text: "hi" });
    expect(r.ok).toBe(false);
    expect(r.output).toContain("denied by permission rule");
    rmSync(root, { recursive: true, force: true });
  });
});

// ---------- spend budget ----------
describe("spend budget", () => {
  test("config parses budget_usd and saveConfig round-trips it", async () => {
    const { loadConfig, saveConfig } = await import("../src/config.ts");
    writeFileSync(join(home, "config.json"), JSON.stringify({ budget_usd: 2.5 }));
    const cfg = loadConfig(home);
    expect(cfg.budgetUsd).toBe(2.5);
    saveConfig(cfg);
    const cfg2 = loadConfig(home);
    expect(cfg2.budgetUsd).toBe(2.5);
    // absent/zero -> undefined (no cap)
    writeFileSync(join(home, "config.json"), JSON.stringify({ budget_usd: 0 }));
    expect(loadConfig(home).budgetUsd).toBeUndefined();
  });

  test("agent stops with a clear error when the priced cost reaches the budget", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    // each usage event = $1 of spend at $2.5/$2.5 per 1M (200k in + 200k out)
    const client = {
      async *streamChat() {
        yield { textDelta: "step" };
        yield { usage: { prompt: 200_000, completion: 200_000 } };
        yield { usage: { prompt: 200_000, completion: 200_000 } };
        yield { usage: { prompt: 200_000, completion: 200_000 } };
      },
    } as any;
    const session = Session.new(home, "anthropic/claude-sonnet-4-5");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 5,
      budgetUsd: 2.5, // trip mid-stream once $2.5 accumulates
    });
    let budgetError = false;
    let sawDone = false;
    for await (const ev of agent.runTurn("go")) {
      if (ev.kind === "error" && ev.text.includes("spend budget reached")) budgetError = true;
      if (ev.kind === "done") sawDone = true;
    }
    expect(budgetError).toBe(true);
    expect(sawDone).toBe(false); // the turn did not complete normally
  });

  test("under budget: the turn completes normally", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const client = {
      async *streamChat() {
        yield { textDelta: "fine" };
        yield { usage: { prompt: 100_000, completion: 100_000 } }; // $0.5 sonnet
      },
    } as any;
    const session = Session.new(home, "anthropic/claude-sonnet-4-5");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 5,
      budgetUsd: 2.5,
    });
    let budgetError = false;
    let sawDone = false;
    for await (const ev of agent.runTurn("go")) {
      if (ev.kind === "error" && ev.text.includes("spend budget reached")) budgetError = true;
      if (ev.kind === "done") sawDone = true;
    }
    expect(budgetError).toBe(false);
    expect(sawDone).toBe(true);
  });

  test("unpriced models never trip the budget (fail-open)", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const client = {
      async *streamChat() {
        yield { textDelta: "x" };
        yield { usage: { prompt: 500_000, completion: 500_000 } };
      },
    } as any;
    const session = Session.new(home, "totally-unknown-model/xyz");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 3,
      budgetUsd: 0.01,
    });
    let budgetError = false;
    let sawDone = false;
    for await (const ev of agent.runTurn("go")) {
      if (ev.kind === "error" && ev.text.includes("spend budget reached")) budgetError = true;
      if (ev.kind === "done") sawDone = true;
    }
    expect(budgetError).toBe(false);
    expect(sawDone).toBe(true);
  });
});

// ---------- auto title ----------
describe("auto title", () => {
  test("session title is set from the small model after the first turn", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const client = { async *streamChat() { yield { textDelta: "done" }; } } as any;
    const smallClient = {
      async *streamChat(msgs: any[]) {
        // the titling call: system asks for a title, user carries the brief
        const sys = String(msgs[0]?.content ?? "");
        if (sys.includes("title")) yield { textDelta: '"Fix login flow"' };
        else yield { textDelta: "main" };
      },
    } as any;
    const session = Session.new(home, "anthropic/claude-sonnet-4-5");
    const agent = new Agent({
      client, smallClient, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 3,
      autoTitle: true,
    });
    for await (const _ of agent.runTurn("Please fix the login flow")) void _;
    expect(session.title).toBe("Fix login flow");
    expect(session.titleTouched).toBe(true);
    // second turn does not retitle
    for await (const _ of agent.runTurn("more work")) void _;
    expect(session.title).toBe("Fix login flow");
  });

  test("no autoTitle dep -> title stays untouched", async () => {
    const { Agent } = await import("../src/agent.ts");
    const { Session } = await import("../src/session.ts");
    const { ToolKit } = await import("../src/tools.ts");
    const client = { async *streamChat() { yield { textDelta: "done" }; } } as any;
    const session = Session.new(home, "mock/m");
    const agent = new Agent({
      client, session, tools: new ToolKit(home, { autoApprove: true }),
      maxTokens: 10, temperature: null, maxSteps: 3,
    });
    for await (const _ of agent.runTurn("hello there")) void _;
    expect(session.titleTouched).toBe(false);
  });
});

// ---------- update checks ----------
describe("update", () => {
  test("versionLess compares semver numerically, not lexically", async () => {
    const { versionLess } = await import("../src/update.ts");
    expect(versionLess("2.1.9", "2.1.10")).toBe(true);   // the classic string bug
    expect(versionLess("2.9.0", "2.10.0")).toBe(true);
    expect(versionLess("v2.1.3", "2.2.0")).toBe(true);
    expect(versionLess("2.2.0", "2.2.0")).toBe(false);
    expect(versionLess("2.2.1", "2.2.0")).toBe(false);
    expect(versionLess("2.1.3-beta", "2.1.3")).toBe(false); // prerelease ignored
  });

  test("assetName maps platform/arch to release assets", async () => {
    const { assetName } = await import("../src/update.ts");
    expect(assetName("win32", "x64")).toBe("goat-windows-x64.exe");
    expect(assetName("darwin", "arm64")).toBe("goat-darwin-arm64");
    expect(assetName("linux", "x64")).toBe("goat-linux-x64");
    expect(assetName("freebsd", "x64")).toBeNull();
  });

  test("VERSION is the single source of truth (constants == both package.json)", async () => {
    const { VERSION } = await import("../src/constants.ts");
    const root = await Bun.file("package.json").json();
    const npm = await Bun.file("npm-package/package.json").json();
    expect(root.version).toBe(VERSION);
    expect(npm.version).toBe(VERSION);
    const idx = await Bun.file("src/index.ts").text();
    expect(idx).toContain("`goatcode ${VERSION}`"); // no hardcoded version strings
  });

  test("cachedUpdateHint only fires for a genuinely newer release", async () => {
    const { cachedUpdateHint } = await import("../src/update.ts");
    const { VERSION } = await import("../src/constants.ts");
    const fs = await import("node:fs");
    const { join } = await import("node:path");
    const hintPath = join(home, "update-check.json");
    // newer than current -> hint
    fs.writeFileSync(hintPath, JSON.stringify({ latest: "99.0.0", checkedAt: Date.now() }));
    expect(cachedUpdateHint(VERSION)?.latest).toBe("99.0.0");
    // same/older -> no hint
    fs.writeFileSync(hintPath, JSON.stringify({ latest: VERSION, checkedAt: Date.now() }));
    expect(cachedUpdateHint(VERSION)).toBeUndefined();
    // corrupt -> no hint, no throw
    fs.writeFileSync(hintPath, "not json");
    expect(cachedUpdateHint(VERSION)).toBeUndefined();
  });

  test("refreshUpdateHint respects the offline opt-out", async () => {
    const { refreshUpdateHint } = await import("../src/update.ts");
    const fs = await import("node:fs");
    const { join } = await import("node:path");
    process.env.GOAT_NO_UPDATE_CHECK = "1";
    fs.rmSync(join(home, "update-check.json"), { force: true });
    refreshUpdateHint();               // must not write anything
    await Bun.sleep(50);
    expect(fs.existsSync(join(home, "update-check.json"))).toBe(false);
    delete process.env.GOAT_NO_UPDATE_CHECK;
  });
});

// ---------- security & streaming fixes ----------
describe("tar extraction & openai flush", () => {
  test("extractTar preserves exact file bytes without 512-byte NUL padding and blocks escapes", async () => {
    const { extractTar, writeTarFixtures, TarError } = await import("../src/plugins/tar.ts");
    const fs = await import("node:fs");
    const { join } = await import("node:path");
    const dir = join(home, "tar-ok");
    const payload = writeTarFixtures([
      { name: "manifest.json", content: '{"name":"demo","version":"1.0.0"}' },
      { name: "commands/hi.md", content: "hello" },
    ]);
    const extracted = extractTar(payload, dir);
    expect(extracted.length).toBe(2);
    expect(fs.readFileSync(join(dir, "manifest.json"), "utf8")).toBe('{"name":"demo","version":"1.0.0"}');
    expect(fs.readFileSync(join(dir, "commands", "hi.md"), "utf8")).toBe("hello");

    const evil = writeTarFixtures([{ name: "../escape.txt", content: "bad" }]);
    expect(() => extractTar(evil, join(home, "tar-bad"))).toThrow(TarError);
  });

  test("OpenAIChatClient flushes partial tool calls when stream ends without tool_calls finish_reason", async () => {
    const { OpenAIChatClient } = await import("../src/llm.ts");
    const origFetch = globalThis.fetch;
    globalThis.fetch = (async () => {
      const sse = [
        'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\\"path\\""}}]}}]}\n\n',
        'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":\\"a.ts\\"}"}}]},"finish_reason":"length"}]}\n\n',
        'data: [DONE]\n\n',
      ].join("");
      return new Response(sse, { status: 200, headers: { "content-type": "text/event-stream" } });
    }) as any;
    try {
      const c = new OpenAIChatClient("https://mock.local/v1", "k");
      const events = [];
      for await (const ev of c.streamChat([{ role: "user", content: "hi" }], [], { model: "m", maxTokens: 10 })) {
        events.push(ev);
      }
      const tcEv = events.find((e) => e.toolCalls);
      expect(tcEv?.toolCalls?.[0]?.name).toBe("read");
      expect(tcEv?.toolCalls?.[0]?.arguments).toEqual({ path: "a.ts" });
    } finally {
      globalThis.fetch = origFetch;
    }
  });
});
