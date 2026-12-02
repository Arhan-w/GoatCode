<div align="center">

<p>
  <img src="docs/assets/banner.jpg" alt="ibex — Minimal Autonomous AI Coding Agent" width="100%" />
</p>

<h1>ibex</h1>
<p><em>Formerly GoatCode · Minimal, blazing-fast autonomous AI coding agent for the terminal &amp; web</em></p>

<p>
  <a href="https://github.com/Arhan-w/ibex/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Arhan-w/ibex/ci.yml?branch=main&style=for-the-badge&logo=githubactions&logoColor=white&label=CI&color=a855f7" alt="CI/CD" /></a>
  <a href="rust/Cargo.toml"><img src="https://img.shields.io/badge/Rust-Native_Core-a855f7?style=for-the-badge&logo=rust&logoColor=white" alt="Rust Core" /></a>
  <a href="https://www.npmjs.com/package/ibex-cli"><img src="https://img.shields.io/npm/v/ibex-cli?style=for-the-badge&logo=npm&logoColor=white&label=npm%20ibex-cli&color=6366f1" alt="npm ibex-cli" /></a>
  <a href="https://www.npmjs.com/package/@arhan-w/ibex"><img src="https://img.shields.io/npm/v/%40arhan-w%2Fibex?style=for-the-badge&logo=npm&logoColor=white&label=%40arhan-w%2Fibex&color=4ade80" alt="npm @arhan-w/ibex" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-38bdf8?style=for-the-badge" alt="License: MIT" /></a>
  <a href="https://github.com/Arhan-w/ibex"><img src="https://img.shields.io/github/stars/Arhan-w/ibex?style=for-the-badge&color=facc15" alt="GitHub Stars" /></a>
</p>

<p>
  <strong>180+ LLM providers</strong> · <strong>Native Rust TUI + Monaco Web IDE</strong> · <strong>Multi-repo code graph</strong> · <strong>P2P collab</strong> · <strong>Signed plugins</strong>
</p>

<p>
  <a href="https://www.npmjs.com/package/ibex-cli"><strong>npm (ibex-cli)</strong></a> ·
  <a href="https://www.npmjs.com/package/@arhan-w/ibex"><strong>npm (@arhan-w/ibex)</strong></a> ·
  <a href="https://github.com/Arhan-w/ibex/actions"><strong>CI</strong></a> ·
  <a href="https://github.com/Arhan-w/ibex/releases"><strong>Releases</strong></a> ·
  <a href="https://github.com/Arhan-w/ibex/issues"><strong>Issues</strong></a>
</p>

<p>
  <a href="#-install--quick-start">Install</a> ·
  <a href="#%EF%B8%8F-tui--web-ide">TUI &amp; Web IDE</a> ·
  <a href="#-comparison">Compare</a> ·
  <a href="#%EF%B8%8F-architecture">Architecture</a> ·
  <a href="#-demos">Demos</a> ·
  <a href="#-commands--shortcuts">Commands</a> ·
  <a href="#-documentation">Docs</a>
</p>

</div>

---

<p align="center">
  <img src="docs/assets/showcase.svg" alt="ibex Ratatui TUI and Monaco Web IDE" width="100%" />
</p>

## ⚡ Why `ibex`?

Most terminal coding agents force you into a single vendor, wrap only OpenAI-compatible endpoints, or ship heavy runtimes with no local IDE or code intelligence. **`ibex`** gives you everything in one minimal, unchained binary:

- **Native Rust Core (`ibex`) + TypeScript Runtime (`goat`)** — Instant startup, zero-bloat `ratatui` noir TUI, syntax-highlighted fenced code blocks, interactive `Ctrl+P` palette, and visual `[████░░░░]` context meter.
- **4 Native Wire Formats (180+ Providers)** — OpenAI Chat Completions, **native Anthropic Messages** (with 90% ephemeral prompt caching), OpenAI Responses, and **native Google Gemini**, plus browser/device **OAuth** (`claude`, `codex`, `gemini`, `github-copilot`, `kimi`) and live **`/models --live`** discovery.
- **Zero-Config Free Tier (`goated-flash`)** — Works immediately with no API key required.
- **Built-in Local Monaco Web IDE (`ibex ide`)** — Full VS Code editor engine bound to `127.0.0.1` with per-boot token auth, live tool streaming, clickable permission cards, and inline diffs.
- **Atomic `multiedit` + `/undo` + `/rewind` + `/fork`** — All-or-nothing multi-hunk file edits, turn-level snapshots, crash recovery, and session branching.
- **Multi-Repo Code Intelligence (`/index`, `/find`)** — Incremental symbol + import graph with ranked keyword, camelCase, and semantic search across multiple repositories.
- **P2P Collaboration & Agent-as-a-Service** — Real-time WebSocket relay with Lamport clock sync + turn handoff (`/share`, `/handoff`), and JSON-RPC 2.0 server (`ibex serve`).
- **Signed Plugin Marketplace & MCP** — Ed25519 signature verification, traversal/symlink-safe `tar.gz` extraction, custom `.md` subagents, and full MCP stdio/HTTP/SSE support.

---

## 📊 Comparison

| Feature | **ibex** | Crow | Claude Code | OpenCode | Cursor |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Native Rust Binary + TS Runtime** | ✅ `ibex` / `goat` | ❌ Bun only | ❌ Node | ✅ Go/TS | ❌ Electron |
| **LLM Providers** | **180+** | 207 (OpenAI only) | Anthropic only | Multi | Closed |
| **Native Anthropic / Gemini / Responses** | ✅ **All 4 + Prompt Cache** | ❌ No Anthropic direct | Anthropic only | Partial | Closed |
| **OAuth Login (Claude / Codex / Copilot / Gemini)** | ✅ | ❌ | Anthropic only | Partial | Closed |
| **Live Remote Model Fetch** | ✅ `/models --live` | ✅ | ❌ | ❌ | ❌ |
| **Built-in Local Web IDE** | ✅ **Monaco (`ibex ide`)** | ❌ | ❌ | ❌ | Proprietary |
| **Multi-Repo Code Graph** | ✅ `/index` + `/find` | ❌ | ❌ | ❌ | Limited |
| **Atomic Multi-Edit + Turn Undo/Rewind** | ✅ | Snapshots | ❌ | ❌ | ✅ |
| **Real-Time P2P Collaboration** | ✅ `/share` + `/handoff` | ❌ | ❌ | ❌ | ❌ |
| **Signed Plugin Marketplace + MCP** | ✅ **Ed25519 + MCP** | ❌ | MCP | MCP | Proprietary |
| **JSON-RPC 2.0 Agent-as-a-Service** | ✅ `ibex serve` | ❌ | ❌ | ❌ | ❌ |
| **Free Built-in Tier** | ✅ `goated-flash` | ❌ | ❌ | ❌ | Limited |
| **Open Source (MIT)** | ✅ | ✅ | ❌ | ✅ | ❌ |

---

## 🚀 Install & Quick Start

### Option 1 — Global Install via npm / Bun / pnpm

```bash
# Install from npm (exposes `ibex` + `goat`)
npm install -g ibex-cli

# Or scoped package
npm install -g @arhan-w/ibex

# Or install directly from GitHub
npm install -g git+https://github.com/Arhan-w/ibex.git

# Or via Bun
bun install -g ibex-cli
```

### Option 2 — One-Line Shell / PowerShell Installer

```bash
# macOS / Linux / Git Bash
curl -fsSL https://raw.githubusercontent.com/Arhan-w/ibex/main/install.sh | bash
```

```powershell
# Windows PowerShell
irm https://raw.githubusercontent.com/Arhan-w/ibex/main/install.ps1 | iex
```

### Option 3 — Cargo (Native Rust Binary)

```bash
cargo install --git https://github.com/Arhan-w/ibex
```

### Option 4 — Homebrew (macOS / Linux)

```bash
brew install --HEAD https://raw.githubusercontent.com/Arhan-w/ibex/main/Formula/ibex.rb
```

### Option 5 — Build From Source

```bash
git clone https://github.com/Arhan-w/ibex.git
cd ibex

# Build optimized native Rust binaries (`ibex` + `goat` compatibility alias)
cargo build --release --workspace

# Run immediately (works with built-in free tier or your own key)
./target/release/ibex
```

### Connect Any Provider (or run zero-config)

```bash
ibex auth anthropic --key sk-ant-...
ibex auth openai --key sk-...
ibex auth gemini --key ...

# Fetch live models from your active provider
ibex models --live

# Headless CI / scripting mode
ibex -p "explain the architecture" --output-format json
```

---

## 🖥️ TUI & Web IDE

### Noir Terminal UI (`ibex`)
- **Syntax-highlighted fenced code blocks** & markdown headings/lists/quotes right inside the terminal
- **`Ctrl+P` Command Palette** — fuzzy search every slash command, skill, plugin, and saved session
- **`Shift+Tab` / `Ctrl+O` Mode Cycle** — `ask before edits` → `accept edits` → `plan (read-only)` → `GOAT MODE (unchained)`
- **Instant Permission Hotkeys** — `[y/1]` Allow once, `[a/2]` Allow for session, `[n/3/Esc]` Deny
- **Visual Context Meter & Spend Guard** — `[████░░░░] 42% · $0.0124` with configurable `budget_usd` ceiling

### Local Monaco Web IDE (`ibex ide`)
```bash
ibex ide --port 4847
```
Launches a local-only (`127.0.0.1`) Monaco editor with explorer tree, dirty tabs, `Ctrl+S` save, live SSE agent tool cards, and clickable permission prompts — zero data leaves your machine except model API calls.

---

## 🏗️ Architecture

<p align="center">
  <img src="docs/assets/architecture.svg" alt="ibex Architecture Diagram" width="100%" />
</p>

<details>
<summary><strong>Explore Repository Structure (Rust + TypeScript)</strong></summary>

```text
├── rust/                          # Native Rust rewrite (ibex + goat binaries)
│   ├── Cargo.toml                 # Tokio, Ratatui, Axum, Reqwest, Ed25519, Ignore
│   └── src/
│       ├── main.rs / cli.rs       # Clap CLI & subcommands
│       ├── tui.rs                 # Ratatui noir TUI, palette, markdown, diffs
│       ├── agent.rs               # Agent loop, retry, circuit breaker, parallel batching
│       ├── llm.rs                 # 4 native SSE streaming wire formats
│       ├── tools.rs               # Sandboxed file/edit/multiedit/bash/web/undo tools
│       ├── code.rs                # Multi-repo symbol indexer & ranked /find
│       ├── collab.rs              # Axum WebSocket relay & Lamport turn sync
│       ├── protocol.rs            # JSON-RPC 2.0 server & constant-time auth
│       ├── plugins.rs             # Ed25519 verification & safe tar.gz extraction
│       ├── ide.rs                 # Local Monaco Web IDE + SSE backend
│       ├── providers.rs           # 183+ embedded catalog + live /models fetch
│       ├── session.rs             # Atomic JSONL persistence, /fork, /search
│       ├── permissions.rs         # Rule matcher (deny > allow > ask, anti-bypass)
│       ├── hooks.rs               # PreToolUse / PostToolUse / Stop command hooks
│       └── doctor.rs              # 8-point system health diagnostics
├── src/                           # TypeScript / Bun runtime & Monaco assets
├── tests/                         # 202 TypeScript integration & unit tests
└── docs/                          # Guides, specs, and visual assets
```

</details>

---

## 🎬 Demos

**[🎥 Watch the 60s Launch Reel](https://github.com/Arhan-w/GoatCode/releases/download/v3.2.0/reel_landscape.mp4)**

<table>
  <tr>
    <td width="50%" align="center">
      <strong>Multi-Repo Code Intelligence</strong><br />
      <img src="docs/assets/demo-code.gif" alt="Code Intelligence Demo" width="100%" /><br />
      <sub><code>/index</code> builds the workspace graph; <code>/find</code> ranks symbols across repos.</sub>
    </td>
    <td width="50%" align="center">
      <strong>Real-Time P2P Collaboration</strong><br />
      <img src="docs/assets/demo-collab.gif" alt="P2P Collab Demo" width="100%" /><br />
      <sub>Share invite codes with Lamport clock sync and turn handoff.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <strong>Parallel Subagent Ultraplan</strong><br />
      <img src="docs/assets/demo-ultra.gif" alt="Ultraplan Demo" width="100%" /><br />
      <sub>Fan out up to 8 parallel subagent scouts and synthesize a plan.</sub>
    </td>
    <td width="50%" align="center">
      <strong>Circuit-Breaker Provider Failover</strong><br />
      <img src="docs/assets/demo-failover.gif" alt="Provider Failover Demo" width="100%" /><br />
      <sub>Automatic fallback chain rotation on rate limits or transient outages.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <strong>Zero-Config Free Tier</strong><br />
      <img src="docs/assets/demo-flash.gif" alt="Zero-Config Free Tier Demo" width="100%" /><br />
      <sub>Boots immediately with embedded <code>goated-flash</code> — zero API key setup.</sub>
    </td>
    <td width="50%" align="center">
      <strong>Crash Recovery &amp; Branching</strong><br />
      <img src="docs/assets/demo-recover.gif" alt="Crash Recovery Demo" width="100%" /><br />
      <sub>Atomic JSONL sessions, <code>/fork</code> branching, and <code>/rewind</code> checkpoints.</sub>
    </td>
  </tr>
</table>

---

## 🛠️ Commands & Shortcuts

| Command | Purpose |
| :--- | :--- |
| `/model <name>` | Switch model or alias (`sonnet`, `opus`, `gpt`, `gemini`, `deepseek`, `flash`) |
| `/models [--live]` | List catalog models, or fetch live models directly from provider API |
| `/providers` | Inspect all 180+ providers and active credential status |
| `/index` · `/find <q>` | Build incremental multi-repo symbol index & search ranked symbols |
| `/undo` · `/rewind` · `/diff` | Revert edits, jump back to turn checkpoints, inspect unified diffs |
| `/fork` · `/compact` · `/search` | Branch conversation, summarize old turns, search saved transcripts |
| `/share` · `/peers` · `/handoff` | Host/join P2P WebSocket collaboration sessions |
| `/doctor [--fix] [--json]` | Run 8-point diagnostics across config, keys, sessions, and storage |
| `Ctrl+P` · `Shift+Tab` · `Esc` | Open command palette · Cycle permission mode · Interrupt generation |

---

## 📖 Documentation

| Guide | Description |
| :--- | :--- |
| **[Getting Started](docs/GETTING_STARTED.md)** | Installation, authentication, and first session |
| **[Custom Agents](docs/AGENTS.md)** | Define reusable `.md` subagent personas with tool allowlists & model overrides |
| **[v3 Rust Plan](V3_PLAN.md)** | Vision and roadmap for the native Rust platform |
| **[Changelog](CHANGELOG.md)** | Release history and milestones |
| **[Contributing](CONTRIBUTING.md)** | Development setup, testing, and PR guidelines |

---

## 🧪 Development & Testing

```bash
# Rust test suite & release build
cargo test --workspace
cargo build --release --workspace

# TypeScript type check & test suite (202 tests)
bun install
bun x tsc --noEmit
bun test --timeout 30000
```

---

## 📜 License

MIT License © 2026 [Arhan](https://github.com/Arhan-w). See [LICENSE](LICENSE) for details.

<div align="center">

<br />

**[⬆ Back to Top](#ibex)**

</div>
