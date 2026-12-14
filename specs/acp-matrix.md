# ACP matrix (spikes 2026-12-14)

How each agent CLI behaves behind the harness. Probes: `tools/acp_probe.py`
(env `CAPS`, `AUTH_METHOD`, `NEW_EXTRA`, `NEW_META`) and `tools/remote_mcp.py`.

| | local login | preamble | trimming global context | delegates fs + terminal to client |
|---|---|---|---|---|
| grok 1.0.50 (`grok agent stdio`) | `authenticate {methodId: "grok.com"}` | private `GROK_HOME`, `[paths] extra_rule_dirs` (`--rules`/`--system-prompt*` ignored in stdio; `GROK_CONFIG` only takes models/features/toolset) | private `GROK_HOME`: `[compat.*]` off, `[skills] disabled`, `auth.json` symlinked. 33.3k → 28.0k input tokens | yes (`fs/read_text_file`, `terminal/*`) |
| codex (`@agentclientprotocol/codex-acp` 2.14.1) | none needed | `CODEX_CONFIG={"developer_instructions": ...}` | pending (global MCPs still load) | no |
| claude (`@agentclientprotocol/claude-agent-acp` 0.117.1) | none needed (subscription via Claude Code) | `session/new.systemPrompt {mode: "append"}` | `_meta.claudeCode.options.settingSources: []`: 88.9k → 33.7k tokens | no |

SSH: Grok uses the client's fs/terminal. Claude and Codex get a remote-tools
MCP server and their native tools off (Claude `disallowedTools`; Codex
`features.shell_tool/unified_exec/apply_patch_freeform = false`). Verified with
a simulated remote; the real SSH transport is not tested yet.
