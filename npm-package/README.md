<div align="center">

# ibex v3.6.0
### Minimalist Agentic Coding CLI & Web IDE (Rust + TypeScript)

[![CI](https://github.com/Arhan-w/ibex/actions/workflows/ci.yml/badge.svg)](https://github.com/Arhan-w/ibex/actions)
[![Release](https://img.shields.io/github/v/release/Arhan-w/ibex?color=a855f7&label=v3.6.0)](https://github.com/Arhan-w/ibex/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

*Every provider. Built-in Monaco IDE. Multi-repo workspaces. Code intelligence. Custom subagents. P2P collaboration.*

[**Install**](#installation) · [**Quick Start**](#quick-start) · [**IDE**](#ibex-ide)

</div>

---

## Installation

### npm / Bun
```bash
npm install -g ibex-cli
# or scoped:
npm install -g @arhan-w/ibex
# or direct from GitHub:
npm install -g git+https://github.com/Arhan-w/ibex.git
```

### Shell / PowerShell
```bash
# macOS / Linux / Git Bash
curl -fsSL https://raw.githubusercontent.com/Arhan-w/ibex/main/install.sh | bash
```
```powershell
# Windows PowerShell
irm https://raw.githubusercontent.com/Arhan-w/ibex/main/install.ps1 | iex
```

### Cargo (Rust)
```bash
cargo install --git https://github.com/Arhan-w/ibex
```

### Homebrew (macOS / Linux)
```bash
brew install --HEAD https://raw.githubusercontent.com/Arhan-w/ibex/main/Formula/ibex.rb
```

Exposes both `ibex` and `goat` commands. Precompiled binaries for Windows/Linux/macOS are on the [Releases page](https://github.com/Arhan-w/ibex/releases).

---

## Quick Start

1. **Run it — that's the whole setup.** No key configured? GoatCode boots on **Goated-Flash-Free** (embedded free model):
   ```bash
   goat
   ```

2. **Add a real provider** whenever you want (switch is automatic):
   ```bash
   goat auth openai sk-...
   ```
   Model aliases work: `/model sonnet`, `/model opus`, `/model flash` (free).

3. **Build the code index, search symbols:**
   ```text
   /index
   /find resolveRepos
   ```

4. **Launch the IDE:**
   ```bash
   goat ide
   ```

5. **Diagnostics:**
   ```text
   /doctor
   ```

---

## Ibex IDE

```bash
ibex ide          # opens http://127.0.0.1:<port>/?token=...
```

- **Editor** — Monaco with the noir theme, tabs, dirty markers, Ctrl+S save, TypeScript/JSON/HTML/CSS language services, 90+ language modes
- **Agent chat** — the exact engine from the terminal; tools stream live, edits refresh the explorer
- **Modes** — ask / accept-edits / plan / bypass from the title bar
- **Local-only** — binds 127.0.0.1 with a per-boot token

`--port N` picks a port; `--no-open` skips the browser.

---

## Custom Subagents

```markdown
# ~/.goatcode/agents/reviewer.md
---
description: Reviews diffs for bugs and security issues
tools: read, grep, glob
---
You are a meticulous code reviewer. Report only real defects…
```

```text
/agents        # list available subagents
```

The main agent sees the descriptions and spawns them via `task subagent_type=reviewer`. Tool allowlists are enforced at dispatch. See [docs/AGENTS.md](https://github.com/Arhan-w/GoatCode/blob/v2-typescript/docs/AGENTS.md).

---

## Comparison

| Feature | GoatCode | Claude Code | Codex CLI | OpenCode |
| :--- | :---: | :---: | :---: | :---: |
| **Providers** | **180+** | Anthropic only | OpenAI only | Multi |
| **Built-in IDE** | ✅ Monaco web IDE | ❌ | ❌ | ❌ |
| **Multi-Repo Workspace** | ✅ | ❌ | ❌ | ❌ |
| **Code Intelligence** | ✅ Tree-sitter + semantic | ❌ | ❌ | ❌ |
| **Custom Subagents** | ✅ markdown-defined | ❌ | ❌ | ❌ |
| **Collab & Relay** | ✅ P2P + invite codes | ❌ | ❌ | ❌ |
| **Agent-as-a-Service** | ✅ JSON-RPC 2.0 | ❌ | ❌ | ❌ |
| **Free Tier** | ✅ Built-in | ❌ | ❌ | ❌ |
| **License** | **MIT** | Proprietary | Proprietary | MIT |

---

## Slash Commands

| Command | Description |
| :--- | :--- |
| `/help` | List all commands and shortcuts |
| `/model <name>` | Switch model or alias (`opus`, `sonnet`, `flash`) |
| `/ide` *(planned alias: `goat ide`)* | — use `goat ide` from your shell |
| `/index` / `/find` | Build & search the multi-repo code graph |
| `/diff` | Every file change this session (+/- lines per file) |
| `/agents` | List custom subagents |
| `/ultraplan` | Fan out to parallel scouts, merge one plan |
| `/share` / `/peers` / `/handoff` | P2P collaboration session |
| `/rewind` / `/undo` | Roll back transcript and/or files |
| `/fork` / `/recover` | Branch sessions / crash recovery |
| `/marketplace` | Signed community plugins |
| `/doctor` | 8-point system health check |
| `/compact` | Summarize old context to free space |

---

## Architecture

```tree
src/
├── agent.ts       # Agent loop: parallel scheduling, retry, fallback, subagents
├── ide/           # GoatCode IDE — Monaco web editor + embedded agent server
├── agents/        # Custom subagent loader (.goat/agents/*.md)
├── code/          # Tree-sitter indexer, semantic embeddings, hybrid search
├── collab/        # P2P relay, Lamport sync, invite codes
├── protocol/      # JSON-RPC 2.0 server & remote agent client
├── plugins/       # Signed marketplace, sandbox isolation
├── tools.ts       # read/write/edit/multiedit/bash(grep|glob)/web/undo
├── session.ts     # Atomic JSONL persistence, crash recovery, branching
├── llm.ts         # 4 wire formats: openai / claude / responses / gemini
├── providers.ts   # 180+ provider catalog, rate limiting
└── tui.tsx        # Ink TUI — noir theme, live tool streaming
```

Run tests: `bun test`

---

## License

MIT License © 2026 Arhan (Goated). See [LICENSE](LICENSE).
