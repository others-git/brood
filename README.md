# brood

Claude Code plugin plus a Rust hook binary. The main session (coordinator) hands work to background subagents; `brood hook` enforces limits, cleans up processes and blocks unsafe commands.

## Install

1. Get the binary from [Releases](https://github.com/others-git/brood/releases) or `cargo install --git https://github.com/others-git/brood`. Put it on `PATH`.
2. In Claude Code: `/plugin marketplace add others-git/brood`, then `/plugin install brood@brood`.
3. Start a new session. (No install: `claude --plugin-dir ./plugin`.)

## Agents

| Agent | Model | Tools |
|---|---|---|
| `brood:researcher` | Haiku | Read, Grep, Glob, WebFetch, WebSearch |
| `brood:implementer` | Sonnet | All |
| `brood:reviewer` | Opus | Read, Grep, Glob, Bash |

Reports start with `STATUS: complete|partial|blocked`, or the agent is sent back. When an agent finishes, brood shows you and the coordinator one line: model, API calls, final context, cache read (plus a fresh-agent warning if it is over `agent_context_limit`). Helpers: foreground only, max `max_helpers`. An agent ending with processes or helpers running is sent back `cleanup_retries` times, then cleaned up.

## Nudged vs refused

Per user message, coordinator only. Memory, plans and scratchpad paths, git-only commands and `free_commands` do not count. `0` disables a threshold.

| Trigger | Threshold | Result |
|---|---|---|
| Work tool calls (reading a file is not one) | `main_tool_budget` (3) | Soft nudge |
| Distinct files read | 6 | Soft nudge |
| Distinct files edited | 3 | Soft nudge |
| Lines in one edit | `trivial_edit_lines` (30) | Soft nudge |
| Work tool calls | `firm_nudge_after` (8) | Firm nudge |
| Coordinator context size | `coordinator_context_limit` (200000 tokens) | Nudge once on crossing; re-armed after it drops (suggests `/compact` or a fresh session with a handoff file) |
| Foreground build or replay (`cargo build`, `make`, `npm run build`) | always | Refused: use `run_in_background` |
| `general-purpose` agent without `model` (`inherit` counts as none) | always | Refused: set `model` |
| `brood:implementer`, `brood:researcher`, `general-purpose` or `claude` with `model` Opus or Fable; `model: inherit` on the two workers | unless the user's message has `#opus` | Refused. Coordinator and subagents alike; a reason does not unlock it. `brood:reviewer` unrestricted |
| `name` on `brood:implementer`, `brood:researcher`, `brood:reviewer` | always | Refused: named agents become idle teammates |
| SendMessage from the coordinator to an agent over `agent_context_limit` (150000 tokens) | limit | Refused: write a handoff file, spawn a fresh agent with its path |

Tests and checks (`cargo test`, `pytest`, `go test`, `npm test`, `cargo check`, `clippy`) run inline.

- **Quick builds:** a foreground compile-only build is allowed after a small edit this turn (at most `trivial_edit_lines` lines, 2 files) with Bash `timeout` at most `quick_build_timeout_secs`. `quick_builds` regexes are allowed anytime, replays included.
- **SendMessage exceptions:** a message starting with `HANDOFF:` gets through (at most 2 per agent), as do structured messages (shutdown requests), `main`, other sessions, and recipients brood can't find or measure. Recipients are matched by agent id or teammate name; the size is the last assistant turn's input plus cache tokens in the agent's transcript. TaskStop is never touched.
- **`#solo`** in a message silences the delegation nudges and the build and replay refusals. **`#opus`** allows Opus and Fable workers for that message. Both count only in text the user typed: tags inside `<system-reminder>`, `<task-notification>`, `<cross-session-message>`, `<agent-message>`, `<teammate-message>` or `<pasted_content>` blocks (an unclosed block hides the rest) are ignored, and the tag must be a whole word.
- Plain `git` commands, `cd`, and `brood merge` never count toward the nudges.

## Cleanup

- Refused: `nohup`, `setsid`, `disown`, `daemonize`, `start /b`, `Start-Process`, a lone `&`. Use `run_in_background`.
- Session end kills that session's leftovers; session start kills dead sessions' leftovers.

## Git safety

| Rule | Action | Override |
|---|---|---|
| `git worktree remove` with uncommitted or untracked files | Refused | `# brood:allow-dirty` (destroys them) |
| Merge or remove the branch or worktree of a running agent | Refused | Wait for its report |
| `merge`, `pull`, `rebase`, `cherry-pick` fails | Warning: keep branch and worktree | None |

`brood merge <branch-or-path> [--verify "<cmd>"]` merges a worktree agent's branch.

Exit 0: merged, worktree and branch removed. 1: conflict or verify failure, kept (log `.git/brood-verify.log`). 2: refused (uncommitted files or live agent).

## Guards

Tripwires, not a security boundary.

| Guard | Trigger | Action |
|---|---|---|
| Loop | Same Bash command `loop_streak` (4) times in a row | Refused |
| Secret / credential | Network command with a secret or credential file | Refused |
| Credential read | `.ssh`, `.env`, `.aws/credentials`, `.netrc` | Asks you |
| Config write | Edit of Claude Code or brood config | Asks you |
| Injection | `scan_tools` output with instruction-like text | Warning |

## Kanban (optional)

Set `kanban = true` or `BROOD_KANBAN=1`. Cards are files `<project>/kanban/<column>/<id>.md` (TOML frontmatter). Commit them.

| Do | How |
|---|---|
| Open board | `brood board --url`, open the URL (`http://127.0.0.1:47777/?token=<token>`). Then bookmark the bare URL. |
| Token | In `board.token` (0600). `brood board --rotate-token` replaces it. API clients send `X-Brood-Token`. |
| Search | Press `/`. |
| Send | Sends a card to a live session. Saves your edits first. |
| Claim | Sessions claim with `kanban_claim`. Cards are claimed on create, released on done or backlog. |
| Decision | Cards in `review` have a Decision box. |

- One board per machine, started by the SessionStart hook, exits 10 minutes after the last session.
- Stale `rev`/`ver` or outside edits give 409. WSL and Windows run separate boards: use different `kanban_port` values.
- MCP tools: `kanban_list`, `kanban_create`, `kanban_update`, `kanban_claim`, `kanban_comment`.
- Sent cards arrive via the plugin monitor (wakes idle sessions), then the hooks (next prompt or `Stop`). Opt-in push: `kanban_push = true` plus `claude --dangerously-load-development-channels plugin:brood@brood`.

### Comments

- Users and sessions comment on a card, as a flat list.
- Sessions use `kanban_comment`; its `awaiting_user` flag shows an "awaiting you" badge.
- User comments are delivered to the owning session.
- If the owner is offline, they wait and go with the next send.
- Stored in the card's `## Comments` section; they never cause a 409.

## Commands

| Command | Function |
|---|---|
| `brood hook` | Hook handler (Claude Code runs it) |
| `brood gc [--dry-run]` | Stop dead sessions' processes, prune old state and dead locks |
| `brood ps` | List session-tagged processes |
| `brood usage [session]` | Token table for a session (default: current, else latest of this project): per agent API calls, average and final context, cache read, output |
| `brood merge` | See Git safety |
| `brood board [--url \| --rotate-token \| --ensure]` | Run the board, print URL, new token, or start detached |
| `brood mcp` | Kanban MCP server (Claude Code runs it) |

## Configuration

`~/.config/brood/config.toml` (macOS `~/Library/Application Support/brood/`, Windows `%APPDATA%\brood\`). All keys optional.

| Key | Default | Function |
|---|---|---|
| `coordinator` | `true` | Coordinator prompt and limits |
| `loop_streak` | `4` | Repeats before refusal |
| `cleanup_retries` | `2` | Send-backs before cleanup |
| `max_helpers` | `3` | Helpers per subagent |
| `main_tool_budget` | `3` | Calls before soft nudge |
| `trivial_edit_lines` | `30` | Edit lines before nudge; quick-build edit limit |
| `firm_nudge_after` | `8` | Calls before firm nudge |
| `agent_context_limit` | `150000` | Tokens above which SendMessage to an agent is refused; `0` = no limit |
| `coordinator_context_limit` | `200000` | Tokens above which the coordinator is nudged once; `0` = off |
| `quick_build_timeout_secs` | `120` | Max Bash timeout for a quick build |
| `quick_builds` | `[]` | Regexes always allowed as builds |
| `free_commands` | `[]` | Regexes for uncounted commands |
| `scan_tools` | `^(WebFetch\|WebSearch\|mcp__.*)$` | Tools whose output is scanned |
| `extra_secret_patterns`, `extra_injection_patterns` | `[]` | Extra regexes |
| `worktree_junk` | `[]` | Extra `name/` or `*.ext` ignored by worktree guard |
| `kanban` | `false` | Enable the board |
| `kanban_port` | `47777` | Board port |
| `kanban_columns` | `["backlog","ready","in-progress","review","done"]` | Board columns |
| `kanban_push` | `false` | Push sent cards as channel events |

Env: `BROOD_COORDINATOR=0`, `BROOD_KANBAN=1|0`, `BROOD_KANBAN_PORT`, `BROOD_AGENT_CONTEXT_LIMIT`, `BROOD_COORDINATOR_CONTEXT_LIMIT`, `BROOD_DATA_DIR`, `BROOD_DEBUG=1`.

## Notes

- Fails open: a broken hook lets the call through.
- Logs: `sessions/<id>/brood.log` and `brood.log` in the data dir (`~/.local/share/brood` on Linux).
