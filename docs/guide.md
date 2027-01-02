# User guide

How to run whycodes, drive the TUI, and configure it. Authentication details
live in [auth.md](auth.md). Crate layout is in [architecture.md](architecture.md).
Install and Homebrew notes: [packaging.md](packaging.md).

On macOS:

```bash
brew tap whycorporation/whycodes https://github.com/whycorporation/whycodes
brew install whycorporation/whycodes/whycodes
```

Homebrew 6+ requires trusting a third-party formula before it will load.
The fully-qualified name trusts only `whycodes`. If the tap is already
present:

```bash
brew trust --formula whycorporation/whycodes/whycodes
brew install whycodes
```

`brew upgrade whycodes` is the update path for that install. `whycodes
upgrade` is for the curl/PowerShell installers and will refuse to overwrite
a Homebrew prefix.

With Cargo (any platform, Rust 1.91+):

```bash
cargo install whycodes-cli --locked
```

Re-run the same command to update a Cargo install.

## Command line

```
Usage: whycodes [OPTIONS] [COMMAND]

Commands:
  run       Start an interactive session (default)
  generate  One-shot, non-interactive turn
  acp       Agent Client Protocol server on stdio, for editors
  pr        Create a pull request from current changes
  github    GitHub operations
  serve     Start the local API / share server
  connect   Attach a TUI to a running serve daemon
  web       Open web UI (not yet implemented; use serve + browser)
  mcp       MCP server management
  provider  Provider management (add, list, remove, default, discover)
  model     Model management
  agent     Agent configuration
  plugins   List shell plugins (plugins.toml + plugin.json)
  config    Configuration management
  session   Session management (list, view, delete, rename, share)
  memory    Cross-session memory (list, search, add, delete, clear, path, …)
  auth      Subscription login via OAuth
  import    Import MCP, permissions, and hooks from other agents
  stats     Show usage statistics
  debug     Show debug information
  slop      Measure agent-induced code slop (ΔLOC / verbosity / erosion)
  upgrade   Self-update
  completions  Shell completion scripts (bash, zsh, fish, powershell, elvish)

Options (global):
  -P, --provider <PROVIDER>  Provider to use
  -m, --model <MODEL>        Model to use
  -a, --agent <AGENT>        Agent name to use
  -d, --dir <DIR>            Project directory (defaults to cwd)
  -c, --continue             Resume this project's most recently updated session
  -r, --resume <SESSION_ID>  Resume a saved session (full id, unique prefix, or -N)
      --fork                 With -c / -r: continue in a copy, keep the original
      --plain                Line-based stdin REPL instead of the TUI
      --debug                Write debug logs under the data dir
      --no-memory            Disable cross-session memory for this process
      --prewalk              Plan on the strong model, edit on the cheap one
      --approval-mode <MODE> auto | important | manual for this run (see Permissions)
```

Unique prefixes work like `git` / `gh`: `whycodes sess` is `session`,
`whycodes deb` is `debug`. An ambiguous prefix (`whycodes s`) is rejected
without guessing. A typo with two equally close matches (`auth logn` →
`login` and `logout`) is not auto-picked and does not print both as if
they were unique.

`whycodes debug --json` prints a camelCase dump (paths, whether env names
are set — never values or tokens).

`whycodes auth status --json` prints one object per provider the config
names or the token store holds: `provider`, `authKind` (`api_key` |
`oauth` | `none`), `credentialSource` (`env:<VAR>` | `config` |
`oauth_store` | `none`, the first hit in the CLI's own precedence), and for
a stored login `expiry`, `validatedAt` and `stale` (not renewed for over a
week). Never a secret. The text output is unchanged.

`whycodes config` reads and writes any key by its dotted path over the
config tree: `default_agent`, `session.tool_profile`, `memory.auto_inject`,
`agents.build.model`, `mcp_servers.<name>.command`. A segment after a list
picks an entry by `name` (`agents.build`) or index (`hooks.0`); quote a
segment with a dot in it (`models."gpt-4.1"`). `log_level` and
`project_path` still work as short forms of `general.log_level` and
`general.project_path`.

- `config get <key> [--json]` prints the effective value and the layer that
  set it, `debug  (from: global)`; a table prints as TOML. `--json` prints
  `{ "key", "value", "overriddenBy" }` with the value in its TOML type and
  `overriddenBy` one of `default`, `global`, `project`, `env` (the same
  layers `-d`/`--dir` resolves at startup).
- `config keys [prefix] [--json]` lists every leaf key (under `prefix`) with
  its effective value and winning layer.
- `config set <key> <value> [--project]` writes only that key, to the
  global `config.toml` or, with `--project`, to `<project>/.whycodes/config.toml`.
  The value is a TOML literal (`true`, `3`, `["a"]`,
  `{ provider_id = "x", model_id = "y" }`); anything else is a string.
  Comments and the other keys in the file stay as they were. The edit is
  refused, and the file left byte-for-byte unchanged, when the value has the
  wrong type, the key is unknown, the merged config would gain a validation
  error (`default_agent` naming no agent, `slop.verbosity` out of range,
  half a Telegram pair, …), the merge would keep a lower layer's value
  (the prompt or tools of a built-in agent; its `model`, `temperature` and
  `top_p` can be set), or `--project` names a key the project layer may not
  set (`websearch.custom`, `custom` as engine or fallback). The first write
  to an existing file copies it to `<file>.bak`; later writes keep that
  backup. The confirmation names the file it wrote. A global edit is checked
  against the defaults and the global file alone; a project overlay may
  still override it in that project (`config get` names the winning layer).
- `config show` prints the global file; `config path` prints its location.

Secrets print as `<redacted>` in `get`, `keys` and `show`: any key whose
last part is or ends in `api_key`, `apikey`, `token`, `secret`, `password`,
`webhook`, `webhook_url` or `authorization`, `key` under `providers`, and
every value in a `headers` table. A whole `${VAR}` reference is a name, not
a secret, and prints as written. Setting a secret works; its confirmation
does not echo the value.

The daemon listens as soon as it starts. While it still connects its MCP
servers, `/v1/health` answers with `ready: false` (`/api/health` with
`status: "starting"`) and every other request waits until it is ready, at
most the per-server start timeout. Servers that did not connect are listed
in `mcp_failed`; the daemon runs without their tools.

The daemon bounds what one client can use. A run takes at most 200 agent
steps (`WHYCODES_SERVE_MAX_TURNS=<n>`, `0` for no limit); a request may ask
for fewer with `max_turns`, never for more. At most 16 runs are in flight,
queued ones included: the next one answers `429`. A run whose client stops
reading its event stream is cancelled once 4096 events are waiting.

`whycodes serve` writes `.whycodes/serve.lock` (pid, port, token; owner-only
on Unix). Every `/api` and `/v1` request must send
`Authorization: Bearer <token>`: loopback is not a boundary, since any web
page you open can reach `127.0.0.1`, and these routes run tools. The token is
random per start; set `WHYCODES_SERVE_TOKEN` to fix it. `whycodes connect`
reads it from that env var, else from the lock of the project it runs in when
the port matches. Only the read-only share pages (`/s/<id>`) need no token. A second
invoke on a TTY offers takeover; stale locks (dead PID, 24h, clock skew)
are removed. CI and `whycodes serve --no-takeover` exit non-zero instead
of prompting. `whycodes connect` names the lock holder when the daemon is
unreachable. The daemon serves the directory it starts in and reads the same
layered config as the TUI there: global, then `<project>/.whycodes/config.toml`,
then `WHYCODES_*`. A session nobody has touched for 10 minutes is saved and
dropped from the daemon's memory; the next request for it loads it again.

The prompt is positional: `whycodes generate "<prompt>"`, not `whycodes -p`.
`generate` (and `run --format json|stream-json`) accept `-t, --max-turns <N>` as
an optional cap with **no default**. Interactive TUI / `whycodes run` ignores
`--max-turns`: the agent runs until it finishes, you cancel, or
the doom-loop guard trips.

`generate --time-limit <SECS>` ends the run after that many seconds, even in
the middle of a command or a model reply, and exits 0 with what is done. The
model is told the limit at the start and what is left at 50, 75 and 90 %, so it
writes a usable result first and improves it after. Use it when something
outside (a CI job, a benchmark) would kill the run anyway, with a value a
little under that limit. Local setup before the first model request is not
counted.

```bash
whycodes -d ./my-project
whycodes generate "Explain the error handling in main.rs" -d ./my-project
whycodes run "Where is the retry logic?" -d ./my-project
git diff | whycodes generate -        # `-` reads the prompt from stdin
whycodes --continue                  # this project's last session (any project's when it has none)
whycodes --resume a1b2c3d4
whycodes --resume a1b2c3d4 --fork   # branch off; a1b2c3d4 stays as it was
whycodes --resume -2                 # the session before the latest one
whycodes session search retry loop   # sessions whose messages mention both words
whycodes session import ./transcript.jsonl --from auto
whycodes -P openai -m gpt-4o generate "Refactor this module"
```

`session search` (alias `grep`) scans saved transcripts: every word must
appear in one message (ASCII case-insensitive), newest sessions first, with
an excerpt. It reads messages at search time instead of keeping an index,
so saving a long session stays fast.

`session import` accepts `--from auto|whycodes|claude|codex|opencode|pi`. Tools do
not replay; resume with `whycodes --resume <id>`.

### Output formats (headless / CI)

`generate` and `run <prompt>` accept `--format` (alias `--output-format`):

| Format | stdout | Use |
|---|---|---|
| `text` (default) | Final assistant text | Humans, simple pipes |
| `json` | One JSON object after the turn | Scripts, jq, cost gates |
| `stream-json` | NDJSON events | Live progress, long tasks |

```bash
whycodes generate "List open TODOs" --format json | jq '{result, usage, session_id}'

whycodes run "Migrate the auth module" --format stream-json -t 20 \
  | jq -r 'select(.type=="result") | .result'

# N prompts, each in its own session, capped at -j workers
whycodes generate "Summarize src/" "Summarize tests/" -j 2 --format json
```

With multiple prompts, `generate` runs each concurrently (semaphore at `-j`).
Every prompt produces a final envelope; a failure never aborts siblings, and
the process exits non-zero if any prompt failed. In `stream-json`, parallel
events are wrapped as
`{"type":"session","session_id":…,"event":{…}}`.

`stream-json` event types: `init`, `text_delta`, `thinking_delta`,
`tool_start`, `tool_end`, `usage`, `status`, `result`, `error`, `cancelled`.

When a headless turn mutates a git worktree, the final `result` object may
include a `slop` field (`delta_loc`, `verbosity`, `erosion`, `verdict`,
`hotspots`, `unparsed_files`). See [Code slop](#code-slop).
The last event is always `result` (with `is_error` and optional `error`).

`generate --atif-trajectory <file>` also writes the run as an ATIF
trajectory (Agent Trajectory Interchange Format, the JSON that Harbor-based
benchmarks read): the prompt, then one step per model call with its text,
reasoning, tool calls, tool results and token usage. It works with every
`--format` and takes one prompt. The file is rewritten whenever a call ends
or a tool finishes, so a run stopped at a time limit still leaves a valid
trajectory; a failed run says why in `notes`.

```bash
whycodes generate "Fix the failing test" --format stream-json --approve-tools \
  --atif-trajectory /logs/agent/trajectory.json
```

Structured formats cannot prompt on stdin. Permission `ask` is **denied**
(the tool result is `is_error` and stamped `denied:headless`) unless the
project `[permission]` already `allow`s that tool, or you pass
`--approve-tools`, or set:

```toml
[session]
headless_ask = "allow"   # deny (default) | allow
```

`WHYCODES_HEADLESS_ASK=allow` is the same overlay. The `question` tool is
still auto-answered (first option, stamped `auto-picked`) — `--format json`
/ `stream-json` has no reply path. Catastrophic shell risk is still
hard-blocked. Prefer explicit permission allow rules in config when a
pipeline must run mutating tools.

## Code slop

Tests tell you whether generated code is *correct*. They do not tell you
whether it is *maintainable*. `whycodes slop` is a cheap, deterministic
signal for mass and mess on the **diff** (changed files), not a whole-repo
average that can hide a 2k-line dump.

```bash
whycodes slop                  # working tree vs merge-base (else HEAD)
whycodes slop --base main
whycodes slop --json           # scripts / CI
```

Untracked files count unless `.gitignore` excludes them; untracked files
under `.whycodes/` (todos, scratch logs, tool artifacts) never count.
TUI and `--plain` also have `/slop` (optional git ref after the command).
Headless `generate --format json` / `stream-json` attach a `slop` object on
the final `result` event when the turn mutated the worktree.

| Number | Meaning |
|---|---|
| ΔLOC | Net lines added minus deleted (`git diff --numstat`) |
| Verbosity | Flagged lines (duplication + trivial wrappers + generated-looking repetition) ÷ SLOC of changed files |
| Erosion | Mass of functions with cyclomatic complexity > 10, divided by mass of all functions. `mass(f) = CC(f) × √SLOC(f)` |

`verdict` is `ok`, `review`, or `block` from project thresholds. Default
stance is **review**, not hard-block — large human refactors should not fail
CI on day one.

```bash
# Fail the job only on block; comment the numbers on review
whycodes slop --base origin/main --json | jq -e '.verdict != "block"'
```

Thresholds live in `config.toml` under `[slop]` and optionally
`.whycodes/slop.toml` (project overlay). Starting defaults (not dogma):
verbosity `0.25`, erosion `0.50`, ΔLOC `800`. Block defaults: `0.40` /
`0.75` / `5000`. Files without a Rust / TypeScript / Python parser are
listed in `unparsed_files` instead of silently scoring 0.

**Do not Goodhart these metrics.** They are tripwires, not a training
objective. Do not auto-rewrite in the same turn that produced the slop;
start a separate cleanup turn. v1 is not an LLM-as-judge and does not
replace `/review`.

## Interactive session

The default interface is a full-screen TUI. `--plain` is a line-based REPL.

Contributors checking a TUI change on Alacritty / Kitty / WezTerm / VTE: see
[tui-term-matrix.md](tui-term-matrix.md).

The screen, top to bottom:

- **Top bar** — git branch and working directory (click to copy the path) on
  the left; the goal, background jobs and the context meter on the right.
- **Transcript** — your prompts (`❯`), tool calls and thinking (`◆`, grouped
  calls `◈`), and answers. A finished turn ends with `Worked for …`.
- **Turn status** (while a turn runs) — `Thinking…`, `Responding…` or
  `Waiting for …`, then elapsed time, streamed tokens and `[stop]`.
- **Prompt box** — the session title on the top border; agent, provider/model
  and approval mode on the bottom border.
- **Shortcut bar** — the keys that apply in the current focus or dialog.

With no messages yet, a welcome box shows the version, the current route and
what to do next (connect a provider, new session, resume, commands), with
recent sessions under it.

| Key | Action |
|---|---|
| `Tab` | Focus prompt ↔ scrollback |
| `Ctrl+T` | Cycle primary agents (`build` ↔ `plan`), when idle |
| `Ctrl+O` | Live session dashboard |
| `Ctrl+N` | New parallel session (up to 8 live) |
| `Ctrl+Tab` | Switch to most recent session |
| `Ctrl+PgUp/PgDn` | Cycle sessions |
| `Esc` | Cancel the in-flight turn; dismiss a dialog; double-Esc clears the draft |
| `?` | Help / keybinding cheatsheet |
| `:` | Command mode (`:theme`, `:q`, …) |
| `Ctrl+P` / `Ctrl+M` | Provider setup / model selection |
| `Ctrl+B` | Toggle sidebar (Files / Diag / MCP / Todos / View) |
| `Alt+A` | Agent hub: `task` / `swarm` workers of this session (see [Agent hub](#agent-hub)) |
| click / `t` | Fold the sticky todo panel (header chevron; finished items stay visible when expanded) |
| `[` / `]` | Cycle sidebar tabs (scrollback focus) |
| `Ctrl+C` | Clear the draft; cancel a running turn; otherwise ask to quit (again to confirm) |
| `Ctrl+Q` | Quit without asking |

A message sent while a turn is running steers it. How soon the turn reads
it depends on how it is sent:

| Send with | Mode | When the running turn reads it |
|---|---|---|
| `Enter` | next step (default) | Before its next request, after the current tool calls finish |
| `Shift+Enter` or `/queue <message>` | queue | Never: it runs as the next user turn once this one ends |
| `Ctrl+Enter` or `/now <message>` | urgent | At the next safe point between the tool calls of a sequential batch. Calls not started yet are not run; each gets the result `Tool not run: the user sent a message first`, and the next request carries the message. A call already running finishes; a batch of read-only calls runs in parallel and finishes as one |

`Shift+Enter` and `Ctrl+Enter` need a terminal that reports modifiers on
Enter (the kitty keyboard protocol; `/terminal-setup` checks and enables
it). Without it both arrive as plain `Enter`, so `/queue` and `/now` are the
portable way to pick a mode. While a turn runs, `Shift+Enter` queues
instead of inserting a newline. While no turn runs, `/queue` and `/now` just
send their message.

If the turn ends before reading a message, it runs as the next turn,
exactly as typed. `@file` mentions are expanded and pasted images attached,
as on a normal submit. A TUI attached to a daemon sends text messages to
`POST /api/session/{id}/steer` with `{"message": "…", "mode":
"next_step" | "queue" | "urgent"}` (`mode` is optional and defaults to
`next_step`); messages with images wait for the turn to end there, because
the daemon chat API is text only.

Rebind keys under `[tui.key_bindings]` as `"key" = "action"`; `"none"`
unbinds a default:

```toml
[tui.key_bindings]
"ctrl+e" = "toggle_sidebar"
"f2" = "model_dialog"
"alt+k" = "scroll_up"
"ctrl+l" = "none"          # keep Ctrl+L from clearing the session
```

Keys: `ctrl` / `alt` / `shift` joined with `+` or `-`, then a character or
`enter`, `esc`, `tab`, `space`, `backspace`, `delete`, `insert`, `home`, `end`,
`pageup`, `pagedown`, `up` / `down` / `left` / `right`, `f1`–`f24`. A plain
character (no Ctrl/Alt) only applies outside the prompt, so typing is never
captured. Dialogs (approvals, pickers) keep their fixed keys, and the session
keys handled before the keymap (`Ctrl+O`, `Ctrl+N`, `Ctrl+T` when idle, `Ctrl+Tab`,
`Ctrl+PgUp/PgDn`) cannot be rebound. Unknown keys or actions are logged and
skipped.

`/keys` lists every active binding (custom ones marked `*`) and flags
conflicts: two config keys that spell the same chord (`ctrl+k` and `ctrl-k`),
chords a terminal only sends with the kitty keyboard protocol when the
startup probe did not find it (`shift+enter`, `ctrl+enter`, `ctrl+tab`,
`ctrl+m`, `ctrl+.`, `ctrl+shift+<letter>`), chords the OS or terminal keeps
(`cmd+…` / `super+…`, Windows Terminal `ctrl+shift+t/w/n/p`, the tmux prefix
`ctrl+b` inside tmux), and the session keys above. When a configured
binding conflicts, the status line says so once at startup; it says it
again only when the set of conflicts changes (a hash is kept in
`key-conflicts.hash` in the data directory).

`/terminal-setup` reports whether the kitty keyboard protocol is on, whether
the TUI runs inside tmux, and which of these `~/.tmux.conf` lines are
missing:

```
set -s extended-keys on
set -as terminal-features 'xterm*:extkeys'
set -g allow-passthrough on
set -g focus-events on
```

It appends the missing ones only after you answer `y` in the dialog, copies
the file to `~/.tmux.conf.bak` first, and says "already configured" on a
second run. A line that already sets one of these options, to any value,
counts as configured. Reload with `tmux source-file ~/.tmux.conf`. In
WezTerm without the protocol it prints `config.enable_kitty_keyboard = true`
for you to add to `~/.wezterm.lua`; it never edits that file. On Windows the
console reports every modifier, so these chords work without the protocol.

Actions: `quit`, `force_quit`, `escape`, `submit`, `scroll_up`, `scroll_down`,
`page_up`, `page_down`, `scroll_to_top`, `scroll_to_bottom`,
`toggle_auto_scroll`, `clear_session`, `toggle_sidebar`, `sidebar_next_tab`,
`sidebar_prev_tab`, `sidebar_tab_1`–`sidebar_tab_6`, `toggle_tasks`,
`agent_hub`, `provider_dialog`, `model_dialog`, `input_home`, `input_end`, `input_left`,
`input_right`, `history_prev`, `history_next`, `newline`, `clear_input`,
`kill_word_back`, `kill_word_forward`, `word_left`, `word_right`,
`toggle_thinking`, `toggle_tool_result`, `toggle_todos`, `switch_agent`,
`toggle_focus`, `file_complete`, `focus_prompt`, `select_prev`, `select_next`,
`prev_turn`, `next_turn`, `copy_selection`, `paste_clipboard`.

Input prefixes (TUI and `--plain`):

- `!ls -la` runs a shell command and attaches its output to the conversation.
- `@src/main.rs` inlines a file into the prompt.

In the TUI you can drag-drop or paste image file paths (png, jpeg, gif, webp).
Staged images show as chips; Enter sends them with the text. Backspace on an
empty draft removes the last attachment.

### Slash commands

Both TUI and `--plain`:

| Command | Description |
|---|---|
| `/help` `/h` | Show help |
| `/exit` `/quit` `/q` | Exit |
| `/new` `/clear` | Start a new session |
| `/rename [name]` | Set the session title (locks auto-title) |
| `/fork [title]` | Continue in a copy under a new id; the original stays as saved |
| `/branch [name]` | Mark this point of the conversation as a named branch (default `branch N`) |
| `/tree` | Conversation tree of user turns (TUI picker, Enter continues from a turn; `--plain` prints it numbered, `/tree <n>` switches) |
| `/mcp` | List connected MCP servers, their prompts (`/mcp__<server>__<prompt>`) and resources |
| `/init` | Create or update `AGENTS.md` |
| `/review` | AI review of git changes (read-only) |
| `/security-review` | Security-focused review of changes |
| `/commit` | Draft (and optionally create) a git commit |
| `/copy` | Copy the latest reply (text only) to the clipboard |
| `/diff` | Git status + `diff --stat` |
| `/undo` | Undo the last turn and put files back as they were before it: edits reverted, files the turn created removed, files it deleted restored, staging area restored. Ignored files, and untracked files over 20 MiB, are never touched. Steps back up to `[session] undo_depth` turns (default 50); past that it says "Nothing older to undo (undo_depth = N)". Files are restored only inside a git work tree, and not after HEAD moved or during a merge or rebase |
| `/redo` | Redo the last undone turn, files included |
| `/share` `/export` | Export the session and print its local share URL |
| `/compact [context]` `/summarize` | Compact the conversation (LLM full-replace; optional note of what to keep) |
| `/fresh` | Skip the provider prompt cache on the next turn (stale cache / wedged stream) |
| `/prewalk restart` | After a prewalk hand-off: plan the next turn on the strong model again |
| `/btw <question>` | Side question: shown once, not written to session history, no `bash`/`write` |
| `/queue <message>` | TUI, while a turn runs: send the message as the next turn, never interrupting this one (same as `Shift+Enter`) |
| `/now <message>` | TUI, while a turn runs: interrupt between tool calls; calls not started yet are skipped with a "not run" result (same as `Ctrl+Enter`) |
| `/tell <id> <message>` | While a turn runs: message a running `task` subagent or swarm worker (`id` prefix from the subagent panel; omit it when only one runs). Read at its next step; if it finishes first, the message is appended to its result for the parent. Local sessions only |
| `/agents` | Agent hub (same as `Alt+A`), also while a turn runs. TUI only |
| `/context` | Context window breakdown |
| `/cost` `/usage` | Session + last-turn token usage (credential **name** only, never the secret) |
| `/stats` | This session at a glance: duration, prompts, requests by model, tool calls (failed ones counted), subagents, todos, edits. Request and tool counts cover this run; a resumed session starts them at zero. All-session totals: `whycodes stats` |
| `/slop` | ΔLOC / verbosity / erosion vs git base (not a test score) |
| `/sessions [words]` | Session picker (Enter to resume); with words, only sessions whose messages mention all of them |
| `/resume [id]` | Resume by id/prefix, or open the picker |
| `/continue` | Resume the most recently updated session |
| `/models [provider/id]` | Show or switch the model |
| `/effort [low\|medium\|high\|xhigh]` | Reasoning effort (TUI: click the chip next to the model) |
| `/agent [name]` | Show or switch the agent |
| `/connect` | Provider and API key setup (starts OAuth when missing) |
| `/login [provider]` | Subscription sign-in |
| `/remember [text]` | Save a durable project memory |
| `/memory` | Show memory path and recent entries |
| `/themes` | Theme picker (TUI) / list names (plain) |
| `/tools` | List tools for the current agent |
| `/info` `/details` | Session details: model, context, token usage, and lines added/removed by this session's `write`/`edit`/`apply_patch` results (approximate: block counts, not a minimal diff) |
| `/doctor` | Environment / config diagnostics, including several `whycodes` installs on PATH |
| `/terminal-setup` | TUI: what this terminal delivers (kitty keyboard protocol, tmux, its config) and, inside tmux, an offer to add the missing settings to `~/.tmux.conf` |
| `/keys` | TUI: active key bindings (defaults and `[tui.key_bindings]`) and the ones that cannot work in this terminal |

When a step reads far less from the provider's prompt cache than the step
before (the cache TTL ran out, the prompt prefix changed, or the model
switched), the status line says how many tokens went uncached:
`Prompt cache miss: 48.4k tokens sent uncached (last step read 46.0k from
cache)`. A `/fresh` turn misses on purpose and is not reported.

Providers drop a cached prefix a few minutes after its last use, so the first
turn after a pause pays for the whole history again. The TUI and the daemon
can keep it warm while a session is idle:

```toml
[session]
cache_warm_minutes = 30   # 0 (default) = off
```

Every 4.5 minutes of idleness, for up to that many minutes after the last
turn, it repeats the last request and hangs up as soon as the provider reports
usage. Each keep-alive is a paid request (cache-read price for the prefix plus
a few output tokens), counted in `/cost`. In the TUI this covers parked
sessions too. The daemon (`whycodes serve`) does the same for each session
after a `/api` chat or `/v1` run, using that turn's provider and model, and
stops as soon as another turn starts on the session. A TUI attached to a
daemon leaves keep-alives to the daemon.

While you type a prompt, the TUI opens the connection to the session's
provider in the background, so the request skips DNS, TCP and TLS setup. It
is a bare `GET` of the provider's host with no API key or prompt, at most once
per 90 seconds per host. Slash commands and attached TUIs do not trigger it.
Turn it off with:

```toml
[session]
preconnect = false
```

#### Branches

One session can hold several paths. `/branch [name]` marks the current point;
`/tree` shows every user turn as a tree, with branch names and the active
path (`●` its last turn, `•` the turns on it, `○` turns on other paths).
Choosing a turn makes it the active leaf: the transcript you see and the one
sent to the model run from the first turn to that one. The next prompt adds a
new child there, and the path you left stays in the tree as a sibling, so
nothing is deleted. Switching is refused while a turn runs. Branches are
saved with the session; sessions from before branches load as one path.
`/compact`, tool-output spill and `/undo` act on the active path only, and
`/undo` history starts over after a switch. `/fork` copies the whole tree to
a new session. Branches are not merged.

TUI only: `/theme [name]`, `/unshare`, `/bg` (list or `kill <id>`),
`/loop` (`/loop 3 <prompt>`; `/loop stop`), `/goal` (below).

`/loop N <prompt>` sends the prompt now and queues N−1 repeats (N defaults
to 3, at most 20). The top bar shows `↻ N queued`. Esc on a running turn, a
failed turn, or `/loop stop` drops the remaining repeats. Repeats belong to
their session: switching sessions does not send them elsewhere.

### Goals

`/goal <condition>` keeps the agent working until the condition holds, for
example `/goal all tests in crates/storage pass and clippy is clean`. Setting
a goal starts a turn that asks the agent to meet the goal as you mean it and
to say so instead of working around it when it cannot. After each turn a
checker (`session.goal_model`, else the session model) reads the condition,
the recent transcript and the findings of earlier checks, and answers met,
not met, or impossible (contradictory goals count as impossible): not met
starts another turn, met or impossible clears the goal. The check cannot run
commands, so the agent has to show the evidence (test output, the finished
change) in the session. An answer without a readable verdict is asked again
once; a second one pauses the goal instead of guessing.

- `/goal` shows the condition, time, turns checked, tokens (plus what the
  checks spent), and the last reason.
- `/goal clear` (or `stop`, `off`, `reset`, `none`, `cancel`) removes it;
  `/new` and `/clear` do too. One goal per session, up to 4,000 characters.
- Three turns in a row without a tool call, a failed or cancelled turn, a
  failed check, or `session.goal_max_turns` turns (default 30, `0` = no cap)
  without meeting it pause the goal; your next prompt resumes it, and the
  turn cap counts again from there. A check that hits a rate limit, server
  error or network error first waits it out (three more rounds, a minute
  apart) so an unattended goal does not stop on a brief outage.
- The top bar shows `◎ goal` (or `◎ goal paused`). A goal is saved with the
  session and restored on resume with its turn count; time and spend start
  fresh.
- For a tighter budget, put it in the condition (`…or stop after 10 turns`).
  The goal does not change permission prompts.
- Not available while attached to a daemon (`whycodes connect`): the
  transcript lives in the daemon.

`--plain` only: `/thinking` toggles thinking output.

Project commands under `.whycodes/commands/` are available alongside these;
see [Custom commands](#custom-commands).

### Sharing a session

`/share` exports the session and prints `http://127.0.0.1:3030/s/<id>`.
Serve it with `whycodes serve` (`WHYCODES_SHARE_PORT` overrides the port).
Nothing leaves the machine. `/unshare` removes the exported files.

Attach another TUI to that daemon (turns run on the server; tools are
auto-approved there). This is **not** `/connect` (OAuth login):

```bash
whycodes serve
whycodes connect                 # new session on 127.0.0.1:3030
whycodes connect 127.0.0.1:3030 --session <id>
whycodes serve --no-takeover     # scripts / CI: fail if a lock is live
```

## Editors (Agent Client Protocol)

`whycodes acp` speaks the [Agent Client Protocol](https://agentclientprotocol.com)
on stdin/stdout, so editors with ACP support (Zed, Neovim and Emacs plugins)
can run WhyCodes as their agent. In Zed's `settings.json`:

```json
{
  "agent_servers": {
    "WhyCodes": {
      "type": "custom",
      "command": "whycodes",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

Each editor session gets an agent rooted at the editor's project directory,
with that directory's layered config, provider, model and credentials, as
`whycodes generate` resolves them (`-P` / `-m` / `--agent` before `acp` apply
to every session). A missing API key fails `session/new` with the usual setup
hint.

- Replies, reasoning, tool calls (with their output) and the todo list stream
  into the editor.
- A tool call that needs approval becomes the editor's permission prompt:
  allow once, always allow that tool for the session, or reject.
- The `question` tool picks its first option, as in headless runs.
- Mentions and attached files arrive as `@path` / embedded context. Images
  are not accepted yet, and MCP servers sent by the editor are ignored: use
  `[mcp_servers]` in config.
- Sessions are saved like any other. The editor can reopen one
  (`session/load` replays the conversation), and `whycodes --resume <id>`
  continues it in the terminal.

## Embed via the SDK (protocol v1)

`whycodes-sdk` is a **thin HTTP client**. It does not link the agent loop.
The daemon is the product; the crate speaks `/v1/*`.

```rust
use whycodes_sdk::{LaunchOptions, RunOptions, WhyCodesClient};

// Attach to `whycodes serve` already running:
let client = WhyCodesClient::connect("127.0.0.1:3030").await?;

// Or spawn a private instance (inherits this process's env / API keys):
let client = WhyCodesClient::launch(LaunchOptions::default()).await?;

let session = client.create_session(None::<String>).await?;
let turn = client
    .run(&session.id, "summarize this repo", RunOptions::default())
    .await?;
println!("{}", turn.text);
client.close().await?;
```

Events on `/v1/sessions/:id/run` are tagged `ev` (`text_delta`, `tool_start`,
`permission_request`, `turn_done`, …). Unknown tags become `Unknown`.
`run()` auto-approves tool `Ask`s and `question`; `run_events()` does not —
answer with `respond_to_permission` / `respond_to_question`.
Closing the event stream before `turn_done` cancels the run: a stream
cannot be joined again, so a turn nobody listens to stops instead of
spending tokens.
`launch({ inherit_logins: false })` uses a private `WHYCODES_HOME`
(config, sessions, auth, memory, skills, browser profile).
`get_history` / `peek`, `list_models` / `set_model`, `rename` / `rewind` /
`compact` are on `/v1`. `run_structured` retries until the reply matches a
JSON Schema subset. Branch on `SdkError.code`.

A daemon serves one project: it lists and loads only the sessions saved for
its project directory (or a folder inside it). `persist: false` on
`POST /v1/sessions` keeps a session in the daemon's memory for its whole
life: it is never written to the database or the recall index. `rename`,
`rewind` and `compact` answer 500 when the change could not be saved.

Same protocol from Node (zero runtime deps, Node 18+):

```ts
import { WhyCodesClient } from "@whycorporation/whycodes-sdk";

const client = await WhyCodesClient.connect("127.0.0.1:3030");
const session = await client.createSession();
const turn = await client.run(session.id, "summarize this repo");
console.log(turn.text);
```

Package source: `sdk/typescript`. `WhyCodesClient.launch()` spawns a private
`whycodes serve`.

`/api/*` remains for TUI attach (`whycodes connect`). New integrations should
use `/v1`.

## Agents

Primary agents run the main conversation (`Ctrl+T` or `/agent`). Subagents
are spawned by the `task` tool (or `swarm` for parallel workers in git
worktrees) and report back. Workers can `swarm_msg` each other (`to` =
`parent` / `all` / `worker-N`). In checkout mode (`[swarm] isolation =
"checkout"`), a `read` of a file another worker wrote is marked stale.
Parallel TUI sessions (`Ctrl+N`) share file claims so they cannot silently
overwrite the same path.

| Agent | Mode | Role |
|---|---|---|
| `build` | primary | Full-access coding (default) |
| `plan` | primary | Read-only planning |
| `ask` | primary | Read-only Q&A |
| `whycodes` | primary | WhyCodes itself: explains it, repairs its config |
| `general` | subagent | Multi-step tasks |
| `explore` | subagent | Fast read-only codebase search |
| `scout` | subagent | External docs and dependency research |

In **build**, high-confidence questions get an ephemeral intent hint so the
model answers instead of over-eager edits. Set
`session.intent_guidance = "off"` to disable.

### The `whycodes` agent

`whycodes` answers questions about WhyCodes itself (where a setting comes
from, why a tool is missing, how skills reach the prompt) and changes its
configuration. Start it with `whycodes -a whycodes`, `/agent whycodes` or
`Ctrl+T`; one-shot: `whycodes -a whycodes generate "Where is config.toml
and what is default_agent?"`. It uses the session model.

Its prompt is short: rules plus a topic index of the bundled `whycodes`
skill. Manuals load on demand, one topic at a time, with `read
skill://whycodes/<topic>` (topics: `overview`, `config`, `agents`, `tools`,
`providers`, `skills`, `memory`, `mcp-lsp`, `permissions-hooks`,
`session-tui`, `repair`); `read skill://whycodes` prints the index. It
reads live values with `whycodes config get` / `config keys` / `debug
--json` and changes them with `whycodes config set` (`--project` for
`.whycodes/config.toml`), naming the file before it writes.

Its permissions keep it off your project: `write` and `edit` are denied
everywhere except the project `.whycodes/` directory (relative paths) and
the global `config.toml`; `apply_patch`, `task`, `swarm` and network tools
are not available; `bash` runs only `whycodes config …` and `whycodes
debug …`. A `write(<glob>)` rule in your `[permission]` that is more
specific than `**` still applies, as for any agent.

### Agent hub

`Alt+A` or `/agents` opens a list of the session's `task` and `swarm`
workers: the ones running in the current turn first, then finished ones,
newest first. Each row shows the id prefix, the agent type, the status
(`running` / `done` / `failed` / `cancelled`), elapsed time, tokens when the
provider reported them, and the last activity (the running step's tool call,
or the first line of a finished worker's output). `↑`/`↓` move; on the
selected row:

| Key | Action |
|---|---|
| `Enter` | Read-only view of the worker's transcript: while it runs, a log of its text, tool calls and the first line of each result, updated after every step; once finished, its saved `.whycodes/agents/<id>.md` (or the final output when nothing was saved). `↑`/`↓`, `PgUp`/`PgDn`, `g` scroll; `q` / `Esc` close |
| `t` | Put `/tell <id> ` in the prompt, to message a running worker |
| `k` | Cancel a running worker. It finishes its current step (the model call and its tool calls), then stops and returns `cancelled by the user` to the parent as its result, with any text it wrote before. The parent's turn goes on |
| `r` | Re-run a finished worker: queues the user message `Re-run worker <id>: <goal>` for when the session is idle, and the parent starts a new `task` call. The UI never calls tools itself |
| `Esc` / `q` | Close |

While the hub or the transcript view is open during a turn, `Esc` closes it
instead of cancelling the turn; `Ctrl+C` still cancels the turn.

Attached to `whycodes serve` (`whycodes connect`), the hub lists the workers
the daemon reports, without logs or token counts, and hides `k` and `r`: the
`/api` has no per-worker cancel, and a re-run belongs to the daemon session.

### Custom subagents

A Markdown file with frontmatter defines a subagent that `task` and `swarm`
accept as `subagent_type`. Existing `.claude/agents/` files work
unchanged:

```markdown
---
name: reviewer
description: Reviews a diff for bugs and missing tests
tools: Read, Grep, Glob
model: inherit
---
You are a careful reviewer. Report findings with file:line references.
```

Files are read from `~/.whycodes/agents/`, `~/.claude/agents/`,
`<project>/.claude/agents/`, and `<project>/.whycodes/agents/`; a later
directory wins on a name clash. `name` defaults to the file name, and a
file without a `description` is ignored (finished workers' `agent://`
output lives in `.whycodes/agents/` too). Built-in names (`general`,
`explore`, `scout`) cannot be redefined.

- `tools` (comma list or YAML list) limits the agent to those tools.
  PascalCase names map to ours (`Bash` → `bash`, `LS` → `list`,
  `mcp__server__tool` → `server_tool`). Without it the agent keeps the
  parent's tools; `disallowedTools` removes tools.
- A definition only narrows the parent's permissions: tools the parent may
  not use stay unavailable, and the todo and nesting tools are removed as
  for `general`.
- `model`: `inherit` uses the session model, `provider/model` or a bare id
  picks one, and no value (or the tier aliases `sonnet` / `opus` /
  `haiku`) uses the normal worker model (`session.model_smol`).
- `prewalk: true`: the agent starts on the strong model (its `model` when
  that names one, else the session model) and switches to the worker
  model after its first edit. No switch when both are the same model.
- The body is the agent's system prompt; AGENTS.md and the skill catalog
  are appended as for built-in workers.
- `output` (a JSON Schema object, written as YAML) makes the agent return a
  typed result; see below.

#### Typed results

A custom agent's `output` key, or the `task` tool's `output_schema`
parameter for one call (it wins over `output`), asks the worker for a
structured result:

```markdown
---
name: auditor
description: Lists risky call sites
tools: Read, Grep
output:
  type: object
  properties:
    findings:
      type: array
      items:
        type: object
        properties:
          path: { "type": "string" }
          line: { "type": "integer" }
          severity:
            enum: [low, medium, high]
        required: [path, severity]
  required: [findings]
---
Find call sites that can panic on user input.
```

The worker's system prompt ends with an instruction to finish with one
fenced ` ```json ` block that matches the schema. The schema always gains a
required `what_i_did_not_check` field (an array of strings), so the result
says what the worker left unverified. When the worker finishes, WhyCodes
takes the last ` ```json ` block and checks it against the supported subset
of JSON Schema: `type` (`object`, `array`, `string`, `number`, `integer`,
`boolean`, `null`, or a list of them), `properties`, `required`, `items` and
`enum`; other keywords are ignored. A missing or invalid block gets one
retry step that quotes the errors. If it is still invalid, the text result
comes back with `structured: null` and the errors; the parent's turn never
fails because of it.

A valid result is stored as `.whycodes/agents/<id>.json` next to the
Markdown artifact (which keeps the prose, without the block). The `task`
result shows the JSON in compact form after the summary, and `read
agent://<id>/<json-pointer>` returns one value pretty-printed, for example
`read agent://task-1/findings/0/path`; `read agent://<id>` still returns the
Markdown. `swarm` workers of a custom agent with `output` are checked the
same way.

The YAML subset covers nested `key: value` maps, `- item` lists, inline JSON
(`{ "type": "string" }`) and `[a, b]` lists, and plain or quoted scalars.
A whole schema can also be inline JSON (`output: {"type": "object", ...}`).
An `output` that does not parse, or is not an object schema, is ignored with
a warning in the log.

The system prompt lists custom agents by name and description. An unknown
`subagent_type` is an error that names the available ones.

## Tools

| Category | Tools |
|---|---|
| Files | `read` (files and the internal URLs below: `skill://`, `agent://`, `proc://`, `rule://`, `pr://`, `issue://`, `mcp://`), `write`, `edit`, `apply_patch` |
| Search | `grep`, `glob`, `list`, `repomap`; `ast_grep`, `ast_edit` in builds with `--features ast-tools` |
| Execution | `bash` (alias `shell`; auto-background after 20s unless `[tools.bash] auto_background = false`) |
| Git | `git_status`, `git_diff`, `git_log`, `git_blame`, `git_commit`, `worktree` |
| GitHub | `github_issue`, `github_pr` (token: env, `gh auth login`, or stored git credentials — not SSH-only remotes) |
| Web | `webfetch`, `websearch`, `browser` |
| Workflow | `task` (`output_schema` for a typed result), `swarm`, `swarm_msg`, `plan`, `todowrite` (`todo`), `todoread`, `question`, `bg`, `wait` (block until a background job finishes, a `/tell` message is pending, or `timeout_secs` elapses; default 60, max 300), `schedule`, `panel`, `checkpoint`, `rewind` |
| Memory | `memory` (`write` / `list` / `search` / `delete` / `learn` / `code_search` / `index`) |
| Extensions | `skill`, `lsp`, `code_mode`, `external_directory`, `truncate`, `tool_search`, `plugin_*` |

Jupyter notebooks (`.ipynb`) are edited as text. `read` shows each cell as a
marker line (`# %% [code] cell:N` or `# %% [markdown] cell:N`) followed by
its source, with a code cell's outputs summarized in one `# out:` line (never
dumped); line numbers and content tags refer to this view. `edit` changes that
view and writes it back as notebook JSON: an unchanged cell keeps its id,
metadata and outputs exactly, a changed code cell loses its outputs and
execution count, a marker without a number (`# %% [code]` or `cell:new`) adds
a cell, and removing a block deletes one. `write` with marker text does the
same; `write` with raw JSON writes it as given. `nbformat`, notebook metadata
and Jupyter's 1-space formatting are kept, and an edit that damages the
markers (a repeated `cell:N`, an unknown cell type) is refused without
writing. `grep` and `apply_patch` still see the raw JSON.

`grep` is in-process (`regex` crate). It skips dot directories, common build
directories and binary files. MCP server tools bind as `{server}_{tool}`.

**Structural search and rewrite** (`ast_grep`, `ast_edit`) match syntax
trees instead of text, for Rust, Python, Go, JavaScript, TypeScript and TSX
(language from the file extension, or `language`). The pattern is code with
metavariables: `$NAME` is one node, `$$$NAME` (or `$$$`) any number, `$_` one
node without capturing, and a name used twice must match the same code, so
`$A == $A` finds self-comparisons. `ast_grep` prints hits like `grep`
(`path:line tag:text`, so `edit` can target them) with the captured
metavariables under each. `ast_edit` replaces every match with `rewrite`
(`$NAME` inserts the capture); it is a dry run by default that returns the
unified diff, and `dry_run: false` writes each file atomically and runs the
project formatter (below). Both are deferred (`tool_search`). `ast_edit` is a
file mutator: permission key `ast_edit`, denied wherever file writes are,
never run in parallel. The tree-sitter grammars add about 5.2 MB to the
binary, so the tools are only in builds with the `ast-tools` feature
(`cargo build --release -p whycodes-cli --features ast-tools`, also part of
`--features full`); release archives do not include them.

**Internal URLs.** `read` resolves a few `scheme://` paths so the model has
one interface for things that are not files; a bare scheme lists what it can
read. `skill://<name>` is a skill body; `agent://<id>` a finished task/swarm
artifact, `agent://<id>/<json-pointer>` one value of its typed result (see
[Typed results](#typed-results)), and `agent://tools/<name>` a long tool
guide; `proc://<job-id>` the
stored log of a background shell job (`.whycodes/scratch/<id>.log`, the file
`bg` reads from memory); `rule://<name>` a project rule file by stem
(`.whycodes/rules/*.md`, `.cursor/rules/*.mdc`, `.clinerules/*.md`,
`.github/instructions/*.md`, the same set the context loader appends to the
system prompt); `pr://<number>` the pull request of the `origin` GitHub
remote with its metadata and body, `pr://<number>/diff` its diff, and
`issue://<number>` an issue (`pr://` / `issue://` list the open ones, first
page). The GitHub schemes use the same token discovery and network allowlist
as `github_pr` / `github_issue` and fail with a clear message when there is
no token or `origin` is not a github.com repository. `mcp://<server>/<uri>`
reads an MCP resource like `mcp_read_resource`; `mcp://<server>` lists that
server's resources and `mcp://` the connected servers. `grep` does not take
these URLs.

Every built-in tool has its own page with the parameter table and the long
guide the model reads: [tools/](tools/README.md). How a call passes the
permission, risk, sandbox and hook gates: [internals/permission-gate.md](internals/permission-gate.md).

MCP servers that offer **resources** add two tools: `mcp_list_resources`
(optionally for one `server`) and `mcp_read_resource` (`server` + `uri`).
Text comes back as is; binary contents are summarized by MIME type and size.
Servers that offer **prompts** become slash commands in the TUI:
`/mcp__<server>__<prompt> args`. Words fill the prompt's arguments in
order, the last argument takes the rest of the line, and the rendered prompt
is sent as your message. `/mcp` lists the connected servers with their
prompts and argument names. (The plain REPL does not run MCP prompts.)

`lsp` talks to language servers already on PATH (or in project-local bins:
`node_modules/.bin`, `.venv`). It auto-detects from cwd markers such as
`Cargo.toml` / `package.json` / `go.mod`. Actions: `diagnostics`, `hover`,
`definition`, `references`, `type_definition`, `implementation`, `symbols`.

After a successful `edit` or `write`, the matching server (started on first
use) gets the new text and errors/warnings for that file are appended to the
tool result, so the model sees type errors without a separate `lsp` call. It
waits up to `edit_diagnostics_ms` (default 1500) for the server's
`publishDiagnostics`; a cold server that is still indexing just adds nothing.
Set `edit_diagnostics_ms = 0` to turn it off.

Before that, the file is run through the project's own formatter when the
project shows it uses one, and the result says so:

| Files | Formatter | Used when |
|---|---|---|
| `.rs` | `rustfmt` (edition from `Cargo.toml`) | `rustfmt.toml` / `.rustfmt.toml` |
| `.go` | `gofmt` | `go.mod` |
| `.py`, `.pyi` | `ruff format`, else `black` | `ruff.toml`, `[tool.ruff]` / `[tool.black]` in `pyproject.toml` |
| JS/TS, JSON, CSS | `biome format` (`node_modules/.bin/biome`, else `biome` on `PATH`) | `biome.json` / `biome.jsonc` |
| `.ts`, `.tsx`, `.js`, `.jsx`, `.json`, `.jsonc`, `.md` | `deno fmt` | `deno.json` / `deno.jsonc` (and no Biome config) |
| JS/TS, JSON, CSS, HTML, Markdown, YAML, … | `node_modules/.bin/prettier` | a Prettier config, or `prettier` in `package.json` (and no Biome / Deno config for that file type) |
| `.c`, `.h`, `.cc`, `.cpp`, `.cxx`, `.hh`, `.hpp`, `.hxx`, `.m`, `.mm`, `.proto` | `clang-format` | `.clang-format` / `_clang-format` |
| `.zig` | `zig fmt` | `build.zig` |
| `.tf`, `.tfvars` | `terraform fmt` | `.terraform.lock.hcl` or a `.terraform` directory |
| `.lua` | `stylua` | `stylua.toml` / `.stylua.toml` |
| `.toml` | `taplo fmt` (run beside its config) | `taplo.toml` / `.taplo.toml` |
| `.ex`, `.exs`, `.heex` | `mix format` (run beside `.formatter.exs`) | `.formatter.exs` |

For web files a Biome config wins over a Deno config, and either wins over
Prettier, so a project that switched formatters is not reformatted by the
old one.

Markers count from the file's directory up to the project root. The
formatter reads the file on stdin, so nothing else is rewritten; a missing
binary, a syntax error or a 10 s timeout leaves the file as written. Turn it
off with:

```toml
[tools.format]
enabled = false
```

Override or disable a server in `config.toml`:

```toml
[lsp]
idle_timeout_ms = 300000
edit_diagnostics_ms = 1500

[lsp.servers.pylsp]
disabled = true

[lsp.servers.pyright]
command = "pyright-langserver"
args = ["--stdio"]
```

`browser` drives a local Chromium/Chrome via CDP (`status`, `open`, `snapshot`,
`click`, `type`, `wait`, `screenshot`, `close`). It is **not** in the core
profile (`tool_search` or `session.tool_profile = "full"`). Permission
defaults to `ask`. The OS sandbox and HTTP domain allowlist do **not** apply
inside the real browser. Set `WHYCODES_BROWSER` if Chrome is not on `PATH`.

`checkpoint` / `rewind` (deferred; `tool_search` or `session.tool_profile = "full"`)
mark conversation state before a speculative investigation and later collapse
that exploratory context into a short report. They do not snapshot files.

`panel` pins a file, unified diff, or mermaid diagram on the TUI sidebar
Preview tab (`action`: `show_file` / `show_diff` / `show_mermaid` / `clear`).
It is not in the core tool profile — activate it with `tool_search` or set
`session.tool_profile = "full"`. `Ctrl+B` toggles the sidebar; `[` / `]`
cycle tabs from scrollback. Set `[tui] show_sidebar = true` to open it by
default.

## Memory

On by default, per project:

- **Auto memory** — a human-editable `MEMORY.md`.
- **Semantic facts** — durable facts in SQLite with embeddings. Top hits are
  appended to your message when the request is built (not to the system
  prompt, so the cached prefix stays stable); new facts are retained after
  each turn.
- **Code RAG** — chunk index via `whycodes memory index`, searched with
  `whycodes memory code-search`.

Manage it with `whycodes memory …`, `/remember` / `/memory`, or the agent's
`memory` tool. Project scope: `.whycodes/memory`. User scope: the data dir.

```toml
[memory]
enabled = true
auto_inject = true
auto_retain = true
```

`whycodes generate` keeps the local retain pass and waits up to 5 seconds
for it before exiting, but skips the extra model call that extracts facts
when the local pass finds none.

`whycodes --no-memory` disables the subsystem for one run. The default
embedder is a local hashing model; `--features onnx` adds MiniLM
(`whycodes memory onnx-smoke` verifies the download).

Past turns are embedded after each turn. Search them with
`whycodes memory session-search "<query>"`; matching excerpts are also
appended to your message as `# Past sessions`. After retain, the fact bank is capped
(`memory.consolidate_max`, default 80) by dropping the least-recalled
entries.

Fact, code, and session searches first take up to 256 candidates from a
SQLite FTS5 index (a query word must occur in the text), then rank them by
embedding similarity, so cost does not grow with the bank. Results print
as short cards under a `shown N of M` header; zero hits mean *none found*,
not *none exist*, and the output names the next call. `grep` keeps its
`path:line tag:text` lines under the same kind of header. The model gets the
path of several hits in one file once, on a line above them.

## Configuration

`~/.whycodes/config.toml` on every OS (`%USERPROFILE%\.whycodes\config.toml`
on Windows). First launch writes that file with `[providers.openrouter]`.
Every key, its default and its env override: [config.md](config.md).
Provider-specific behaviour: [providers.md](providers.md).
The TUI asks for an OpenRouter API key (paste into the modal, or skip —
`/connect` and Ctrl+P stay available). `WHYCODES_HOME` relocates the whole
instance. `whycodes debug` / `whycodes config path` print the resolved path.

**Local model servers.** A server on your own machine needs no key and no
hand-written config. `whycodes provider discover` probes `127.0.0.1` for
LM Studio (`:1234`), vLLM (`:8000`) and llama.cpp server (`:8080`) — one `GET /v1/models` each, 250 ms budget — and lists the
servers that answered with their model ids (`--json` for a machine-readable
list, `--save` to write them to `config.toml`). In the TUI the same probe
runs when you open the provider dialog (Ctrl+P); found servers appear as
rows after the configured providers, and selecting one saves it and
switches to its first model. Either way the result is a provider named
`lmstudio`, `vllm` or `llamacpp` with `api_base` set and no key:

```toml
[providers.lmstudio]
name = "lmstudio"
api_base = "http://127.0.0.1:1234/v1"
models = ["qwen2.5-coder-7b-instruct"]
```

Use it with `whycodes -P lmstudio -m <model>` or `/models lmstudio/<model>`.
Saving never overwrites a provider you configured yourself: a block that
already points at the server is left as is (and the dialog lists it only
once, as that provider), a block with no `api_base` / `base_url` only gets
`api_base` filled in, and a block pointing somewhere else is skipped with
"already configured with a different api_base; skipped".
Probing never runs at startup, and a server that is not running is silent
(debug log only). Ollama is not probed: use its own `ollama` provider.

**0.6.5 moved the instance root.** 0.6.4 and earlier kept config and data
in the platform directory (`directories::ProjectDirs`):

| OS | 0.6.4 and earlier |
|----|-------------------|
| Linux | `~/.config/whycodes` or `~/.config/com.whycorporation.whycodes` |
| macOS | `~/Library/Application Support/com.whycorporation.whycodes` |
| Windows | `%APPDATA%\whycorporation\whycodes` |

On first load of 0.6.5, if `~/.whycodes` does not already contain
`config.toml`, `auth.json`, or `whycodes.db`, those three files are copied
from the old directory. Nothing is deleted there. A set `WHYCODES_HOME`
skips the copy (that tree is yours). Project `.whycodes/` is unchanged.

```toml
[providers.openrouter]
name = "openrouter"
api_key = "sk-or-..."

[providers.anthropic]
name = "anthropic"
api_key = "sk-ant-..."

[providers.openai]
name = "openai"
api_key = "sk-..."
# Extra top-level request fields for this provider (OpenAI, Anthropic and
# custom OpenAI-compatible gateways). `model`, `messages`, `stream`, `tools`
# and `system` are never overridden.
# extra_body = { service_tier = "flex" }

[tui]
theme = "default_dark"

[session]
auto_title = true
# title_model = "anthropic/claude-haiku-4-5-20251001"
# Turns /undo can step back (oldest drop first); 0 = unlimited.
# undo_depth = 50

[mcp_servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]

# Remote MCP (Streamable HTTP; falls back to SSE)
# [mcp_servers.remote]
# url = "https://mcp.example.com/mcp"
# type = "http"   # or "sse" / "auto"
# headers = { Authorization = "Bearer …" }
# A remote tool call may run for 10 minutes; other requests time out after 60 s.

[[agents]]
name = "build"
description = "Default coding agent"
mode = "primary"

# Tripwires for `whycodes slop` / `/slop`. Override per repo in
# `.whycodes/slop.toml`. Do not train the agent to minimize these.
# [slop]
# verbosity = 0.25
# erosion = 0.50
# delta_loc = 800
```

MCP and LSP servers defined in a project's `.whycodes/config.toml`, and
plugins under its `.whycodes/`, load only after you run `whycodes trust` in
that project: a cloned repository cannot start programs on its own. Servers
and plugins in your global config always load. See
[Project trust](config.md).

Remote MCP servers that use OAuth: run `whycodes mcp login <name>`. WhyCodes
finds the server's authorization server (protected-resource metadata, or
the server's own origin for older servers), registers itself as a client,
and opens the browser. The token is stored in `<data_dir>/mcp/auth.json`
(owner-only, separate from provider logins), sent as
`Authorization: Bearer …` on the next connect and refreshed when it
expires. An `Authorization` header in config wins over a stored token. A
server that answers 401 logs a hint to run `mcp login`; `whycodes mcp logout
<name>` forgets the token. Servers whose authorization server does not offer
dynamic client registration still need a header in config.

`whycodes mcp tools [name]` connects to the servers in your global config
(or the one named) and prints the tools each offers, under the names the
model sees and with their arguments (`?` marks an optional one). A server
that does not connect is listed with its error and a hint, and the command
exits non-zero, so it doubles as a health check.

Layers, each overriding the one above:

1. Built-in defaults
2. Global `config.toml` (`~/.whycodes/config.toml`, or `$WHYCODES_HOME/config.toml`)
3. Project `.whycodes/config.toml`
4. `WHYCODES_*` environment variables
5. Project `.whycodes/slop.toml` (slop thresholds only)

`WHYCODES_HOME`, when set, is the instance root: config, sessions, auth,
memory, skills and the browser profile all live under it. `whycodes debug`
prints the resolved paths. Isolated SDK `launch({ inherit_logins: false })`
sets this automatically.

Project instructions belong in `AGENTS.md` at the repository root (`/init`
generates one). WhyCodes also loads sibling instruction files already in the
checkout so you do not have to migrate them: `CLAUDE.md`, `GEMINI.md`,
`.github/copilot-instructions.md`, `.cursorrules`, `.cursor/rules/*.mdc`,
`.clinerules`, `.windsurfrules`, and `.whycodes/AGENTS.md`. Duplicate content
is skipped. In a git repo, parent directories up to the repository root are
included.

A file in a rules directory (`.whycodes/rules`, `.cursor/rules`,
`.clinerules`, `.github/instructions`) may open with a `---` header. A rule
that always applies is loaded without its header. A rule scoped to some
files (`alwaysApply: false`, or `globs` / `applyTo` that do not match
everything) is not loaded: the prompt names it with its files and
`description`, and the agent reads it (`read rule://<name>`) when it works
on a match. A scoped rule costs one line per session instead of its whole
text.

Provider or model extras belong in markdown next to `config.toml` (or the
project `.whycodes/` dir). Long prompts stay out of TOML:

- `prompts/<provider>.md` — every model on that provider (`prompts/xai.md`)
- `prompts/<provider>/<model>.md` — that provider+model (`prompts/xai/grok-4.6.md`)
- `prompts/models/<model>.md` — that model id on any provider

Project files overwrite the same key. Optional YAML frontmatter is stripped.
Switching `/models` rebuilds the session system prompt.

Skills are listed in the system prompt by **name and description only**. The
body is loaded with `read skill://<name>` or `skill` (`action=load`). Project
trees: `.skills/*.skill.md`, `.whycodes/skills/`, `.claude/skills/*/SKILL.md`,
and plugin packages (below). A loaded `<name>/SKILL.md` body starts with the
skill's folder, so the files it names (`references/`, `scripts/`) resolve.
The bundled `whycodes` skill (the product manual, split into topics read as
`skill://whycodes/<topic>`) is always loadable but is not listed in that
catalog; the [`whycodes` agent](#the-whycodes-agent) carries its index.

Finished `task` / `swarm` workers also write `.whycodes/agents/<id>.md`,
readable as `read agent://<id>` (`read agent://` lists them).

Standalone lowercase words in a prompt can change that turn only (the word
stays visible; a hidden notice is added to the LLM request):

- `ultrathink` — careful multi-step reasoning, and the highest thinking
  effort the model supports
- `orchestrate` — fan work out through `task` / `swarm`, verify each phase,
  and finish the request

Disable with `[session.magic_keywords] enabled = false`, or per keyword
(`ultrathink = false`). Paths, identifiers, code spans, and fences do not
match (`orchestrate.ts`, `Ultrathink`, `` `ultrathink` ``).

Model roles (optional; empty = auto small sibling of the session model):

```toml
[session]
model_smol = "anthropic/claude-haiku-4-5-20251001"   # task + swarm workers
model_plan = "anthropic/claude-opus-4-6"            # while /agent plan
reasoning_effort = "medium"                         # low | medium | high | xhigh
prewalk = true                                      # plan strong, edit cheap
```

**Prewalk.** With `prewalk = true` (or `--prewalk`, or
`WHYCODES_PREWALK=1`), a turn starts on the strong model: `model_plan` when
it is set, else the session model. That model reads, plans, and makes the
first edit itself. Once a step has run its first mutating call (`edit`,
`write`, `apply_patch`, or a `bash` command the shell risk check does not
rate safe), the rest of the turn runs on the cheap model: `model_smol`, else
the small sibling of the strong model. The status line says
`Prewalk: handing off to <provider/model> after the plan`. Turns that only
read never switch.

Later turns stay on the cheap model (`Prewalk: continuing on …`) until
`/prewalk restart` in the TUI, or until the session runs on a different
strong model. When the strong model has no cheaper sibling, or the cheap
model's provider is not set up or has no key, the turn stays on the strong
model (the reason is logged at debug level). A turn that already switched to
a `fallback_models` entry does not hand off.

OpenAI-compat and xAI Grok send `reasoning_effort` on thinking models. Default
is `medium`. `xhigh` (Max) is grok-4.6+ only; older Grok models clamp to
`high`. GLM-5+ offers `low`, `high` and `xhigh` (sent as `max`) and defaults to
`high`; `medium` clamps to `high`. In the TUI the current level sits next to
the model name on the prompt border — click it (or `/effort`) to pick.
`ultrathink` in a prompt still raises that turn to `high` (`max` on GLM-5+).

Context-window errors are classified separately from 429s: the same request is
not retried; whycodes compacts once and retries the step. Compaction keeps your
latest prompt and the work since then; when that work alone is long, its last
steps stay and the earlier ones go into the summary. From 85% of the
compaction threshold on, the summary of everything before your latest prompt
is prepared in the background, so the compaction at the threshold applies it
instead of waiting for a model call. With `[session] compaction_method =
"auto"` on an Anthropic model that supports on-demand compaction (a beta;
default is `local`), whycodes asks the API to summarize everything before
your latest prompt instead and keeps that prompt and what followed it word for
word; if the API does not return a summary, the usual compaction runs.
Before every step,
old tool outputs longer than 2,048 characters are saved whole under
`.whycodes/scratch/artifacts/<tool_call_id>.txt` and the transcript keeps
their first 400 characters plus a `read` pointer, so the model can look the
output up instead of running the tool again. A fresh output over 32,768
characters is cut to its head and tail; its whole body is saved to the same
directory and the line that marks the cut names the file, so the part left
out can be read or searched there.

Stream rules abort a draft mid-token when the streamed output matches a
regex, then inject the hint and retry the step. The draft is never added to
the session.

```toml
[[session.stream_rules]]
name = "no-box-leak"
pattern = "Box::leak"
hint = "Don't use Box::leak on production paths; prefer Arc."

[[session.stream_rules]]
name = "no-rm-rf"
pattern = 'rm\s+-rf'
hint = "Never delete directory trees; move them aside instead."
scope = ["tool_args"]        # text (default) | thinking | tool_args
tools = ["bash"]             # tool_args only; empty = every tool
repeat = "once"              # always (default) | once | { after_turns = 3 }
```

- `scope` picks what is matched: `text` is the reply text so far, `thinking`
  the step's thinking so far, `tool_args` each tool call's JSON arguments as
  they stream (so a `tool_args` hit stops the call before it runs).
- `repeat` limits how often a rule fires. `always` (the default) fires on
  every matching draft; `once` fires at most once per session;
  `{ after_turns = N }` fires again once N user turns have passed since its
  last hit. Fired rules are kept on the session but not in the database, so a
  resumed session starts fresh.

A rule can also live in its own file, `.whycodes/rules/<name>.md`, with the
pattern in YAML frontmatter and the hint as the body:

```markdown
---
pattern: '\bunsafe\b'
scope: [text, tool_args]
tools: [edit, write]
repeat: { after_turns: 5 }
---
Do not add `unsafe` blocks; find a safe API instead.
```

`name` defaults to the file stem. Quote the pattern with single quotes (or
leave it bare) so backslashes stay literal. File rules are added to the
config-table rules; a file wins over a table rule of the same name. A rule
file without `pattern` stays an ordinary project rule, and a stream-rule file
is still a project rule too: its body is part of the system prompt and
`read rule://<name>` serves it.

Check rules without a model:

```bash
whycodes rules list                               # every rule, its source and scope
whycodes rules test "let x = Box::leak(v);"       # which rules fire on this text
whycodes rules test 'rm -rf build' --scope tool_args --tool bash
```

`rules test` ignores `repeat`. Without `--tool`, `tool_args` matches only
rules that have no `tools` list.

### Subscription login

`whycodes auth login <provider>` signs in with an existing subscription,
but only after a local `kind: "auth"` plugin is installed — the default
install ships no OAuth clients. Resolution order is env var → config
`api_key` → OAuth store, so an explicit key always wins.
Details: [auth.md](auth.md).

### Themes

29 built-in themes (Catppuccin, Tokyo Night, Rose Pine, Gruvbox, Nord,
Dracula, Solarized, Ayu, …). Set `[tui] theme`, or `/themes` in the REPL.

Drop extra themes next to `config.toml` as JSON using
[opencode's theme schema](https://opencode.ai/theme.json):

```json
{
  "defs":  { "darkRed": "#e06c75" },
  "theme": { "error": { "dark": "darkRed", "light": "#d1383d" } }
}
```

Each file provides `name` and `name-light`. Only `background`, `text`,
`border` and `accent` are required; the rest falls back to the built-in.
A file theme wins over a built-in of the same name. A malformed file is
skipped without taking the TUI down.

The prompt footer (bottom-right of the input box) and the home welcome box
color the active agent and the provider/model. Built-ins: `build` uses
`success`, `plan` uses `accent`, `ask` uses `info`, and the model uses
`info`. Override per agent (or `model`) in config:

```toml
[tui.agent_colors]
build = "#7aa2f7"
plan = "accent"
ask = "info"
model = "secondary"
```

Values are `#rgb` / `#rrggbb`, a theme role (`accent`, `success`, `info`,
`warning`, `error`, `primary`, `secondary`, `thinking`, `dim`), or an
ANSI name (`red`, `green`, …). Theme JSON can set the same slots as
`agentBuild`, `agentPlan`, `agentAsk`, and `model`.

### Permissions

```toml
[permission]
bash = "ask"
edit = "allow"
webfetch = "allow"
"mymcp_*" = "deny"
```

`allow` runs immediately, `deny` blocks. `ask` means "prompt if the
approval mode says so": a y/n dialog in the TUI, a stdin prompt in `--plain`.
An `edit` or `write` prompt shows the change it would make (the diff for an
edit, the new content and line counts for a write), computed without
touching the file; when the edit would not apply, the prompt lists the
arguments instead.

**Approval mode** (`[general] approval_mode`, `WHYCODES_APPROVAL_MODE`,
`--approval-mode`, or `/mode` in the TUI) decides which `ask` actually
prompts. The default is
`auto`: an `ask` is allowed without a prompt, routine `question` calls are
auto-answered while todos or background jobs are open, and only `deny`
rules, catastrophic shell commands and the sandbox still stop a call. A
failed tool call is retried up to twice, except shell commands (a non-zero
exit is the command's answer) and workflow tools such as `task` or `bg`.
`important` prompts on questions and on high-risk tools (`browser`, a shell
command at or above the risk threshold, a file write outside the project).
`manual` prompts on every `ask`. The prompt box shows the current mode on
its bottom border.

`--approval-mode <auto|important|manual>` sets the mode for one run and
wins over the config key and the environment variable; nothing is saved.
It also takes the aliases the config key accepts (`dontask` = `auto`,
`ask` / `default` = `important`, `always` = `manual`). It applies to the
TUI (`/mode` opens on it, and choosing a mode there still saves it as
usual), `--plain`, and `run` / `generate` with text output, where a prompt
is a stdin `y/N`. With `--format json` / `stream-json` the mode does not
change permission asks: they follow `session.headless_ask` and
`--approve-tools` (below). `task` / `swarm` workers follow the same mode.

In the TUI, a permission prompt answers to `y`/`a` (allow) and `n`/`d`/Esc
(deny). To say something else instead, press Tab: the keys go to the
prompt box while the prompt stays on screen. Type a message and press
Enter: every pending call is denied (the result reads `denied: user
replied`) and the message goes to the running turn, which reads it right
after those results. Tab or Esc goes back to the y/n keys without
answering; Enter on an empty draft or a `/` command denies nothing.

When a prompt would be shown, the surface decides how it is answered:

| Condition | Result for `ask` |
|---|---|
| `WHYCODES_AUTO_APPROVE=1` (`--plain` only) | auto-allow |
| `WHYCODES_AUTO_DENY=1` (`--plain` only) | auto-deny |
| stdin is not a terminal or `CI` is set (`--plain`) | auto-deny |
| `--format json` / `stream-json` | deny (`denied:headless`) unless `--approve-tools` or `session.headless_ask = "allow"` |
| Attached to `whycodes serve` | the daemon's policy (tools are auto-approved there) |

The two environment variables are read by the plain-REPL prompter only; the
TUI, the daemon and structured output install their own prompters and
ignore them.

### Shell command risk

The table above decides by tool *name*, before the command is known. Shell
commands are also classified by what they would destroy:

| Level | Meaning | Example |
|---|---|---|
| `safe` | Read-only, or confined to the project | `cargo build`, `rm build.log` |
| `caution` | Writes or deletes inside the project | `rm -rf target`, `git reset --hard` |
| `destructive` | Outside the project, or hard to undo | `rm -rf /tmp/x`, `git push --force` |
| `catastrophic` | Home, system, or a whole disk | `rm -rf ~`, `mkfs`, `dd of=/dev/sda` |

```toml
[security]
bash_risk_threshold = "destructive"   # caution | destructive | off
```

The threshold is the lowest level that prompts. Default is `destructive`:
`caution` would prompt on ordinary cleanup like `rm -rf target`.

`destructive` also covers commands whose effect lands outside the machine's
project and cannot be taken back: `git push --force` (any `--force…` flag
or a `+refspec`), `git push --delete`, `kubectl delete`, `terraform destroy`,
`docker system prune`, `docker volume rm`, `crontab -r`, `kill -9 -1`, and
`cargo publish` / `npm publish` without `--dry-run`. `git stash clear`,
`git branch -D` and `git reflog expire` are `caution`.

A command handed to a Windows shell is read like one handed to `sh -c`:
`powershell -Command "Remove-Item -Recurse -Force ~"`, `pwsh -c "…"` and
`cmd /c "rd /s /q %USERPROFILE%"` are refused the way `rm -rf ~` is.
`Remove-Item` (`ri`), `del`, `erase` and `rd` count as deletes, with
`-Recurse` / `-Force` and `/s` / `/q` as their flags. An encoded PowerShell
command cannot be read and prompts. `Format-Volume`, `Clear-Disk`,
`Initialize-Disk` and `Remove-Partition` are `catastrophic`.

The same level covers deletes in a cloud or on a registry, and stopping
the machine: `gh … delete`, `aws s3 rm --recursive` / `rb` and any
`delete-*` / `terminate-*` call, `gcloud` / `az … delete`, `helm uninstall`,
`docker compose down -v`, `dropdb`, `redis-cli FLUSHALL`, `cargo yank`,
`npm unpublish`, `shutdown`, `reboot`.

`find … | xargs rm` is judged by the search roots of the `find`, as
`find -delete` is: under `/` or the home directory it is refused, outside
the project it prompts, inside it is `caution`.

A write to account or system configuration prompts whether it overwrites or
only appends: a dot entry in the home directory (`~/.ssh/authorized_keys`,
`~/.bashrc`, `~/.config/…`) or a file under `/etc`, `/usr`, `/bin`,
`C:\Windows` and the like. That covers redirects (`>`, `>>`) and the files
`cp`, `install`, `ln`, `tee`, `touch`, `sed -i`, `curl -o`, `wget -O`,
`tar -C`, `unzip -d` and `rsync` write. Reading those files, and writing
anywhere else outside the project such as `/tmp`, is unchanged.

A script handed to an interpreter (`python -c`, `node -e`, `perl -e`,
`ruby -e`, `php -r`) is not shell, so its targets cannot be classified. A
literal one that calls a delete (`shutil.rmtree`, `os.remove`,
`fs.rmSync`, `unlink`, `rm_rf`, …) prompts; other literal scripts run.

The command is parsed as shell, not matched as text, so the level follows
what would actually run:

- A `cd` earlier in the line is followed: `cd ~ && rm -rf .` and
  `cd / ; rm -rf *` are refused like `rm -rf ~`, and `cd /tmp/work && rm -rf
  build` prompts. After a `cd` that cannot be followed (`cd $DIR`, `cd -`,
  `popd`) a relative target is unknown and prompts.
- A command stored for later is assessed when it is stored:
  `alias ls='rm -rf ~'`, `trap 'rm -rf ~' EXIT`.
- `~alice` is another account's home directory and is refused like `~`.
- `git reset --hard`, `git clean -f` and the like are `caution` in the
  project and prompt when they run in another repository (`git -C <dir>`,
  or after a `cd` out of the project).
- Programs that run another command are looked through: `sudo`, `env`,
  `timeout`, `xargs`, `busybox`, `setsid`, `strace`, `watch`, `flock`,
  `pkexec`, `runuser`, and the string of `sh -c`, `su -c` and `script -c`.
  Text piped into a shell is read as the script (`echo "rm -rf ~" | bash`);
  a decoder piped into one (`base64 -d | sh`) cannot be read and prompts.
- Variables assigned earlier in the line are followed: `DIR=/; rm -rf $DIR`,
  `d=~; rm -rf "$d"`, `X=~ rm -rf $X`, `export T=$HOME && rm -rf "$T"` and
  `for d in build ~; do rm -rf $d; done` are refused. A variable whose value
  is not known still prompts (`rm -rf "$OUT"` is `destructive`).
- Command and process substitutions are judged by their body:
  `echo $(rm -rf ~)` and `diff <(rm -rf ~) x` are refused.
- Here-documents are data: `cat <<EOF` with `rm -rf ~` in its body is `safe`.
  Fed to a shell (`bash <<EOF`, `cat <<EOF | sh`, `bash <<< '…'`) the body is
  judged as a script.
- Redirections are typed: `2>&1` and `>&2` touch no file, `> /tmp/x`,
  `>| file`, `&> file` and `>&file` truncate one. A redirection written first
  (`>/dev/null rm -rf ~`) does not hide the command.
- Quoting is exact, including `$'…'` escapes (`rm -rf $'\x2f'etc` is
  `rm -rf /etc`).

A line the parser cannot read (unbalanced quotes, PowerShell, `cmd.exe`
syntax) falls back to a simpler word splitter, which errs towards asking.
Comments are read by that splitter too, because `cmd.exe` has no `#`
comments: `echo # & rm -rf ~` is refused.

`catastrophic` is refused outright and **cannot be approved** — not by a
prompt, not by `bash = "allow"`, not by `bash_risk_threshold = "off"`.

`task` and `swarm` workers apply the same refusal and the same shell and
path `deny` rules. A worker cannot prompt, so a command the parent would
ask about (a `destructive` command, or a shell / path `ask` rule) runs only
in `auto` approval mode; in `important` or `manual` the worker gets a
refusal that names the mode and the parent session has to run it.

A still-running `bash` that is not catastrophic is auto-detached after 20s
(default) and returns `job_id` + last lines. Completions arrive once on a
later turn. Detached stdout/stderr is also written to
`.whycodes/scratch/<job-id>.log` (the first 64 MiB). Opt out:

```toml
[tools.bash]
auto_background = false
# auto_background_after_secs = 20
```

A provider may list several named credentials. The session sticks to the
first successful one; a 429 retries the **same model** on the next name.
`reserve` (default `0.10`) keeps the other lane's key off the first pick:
interactive sessions try `interactive` before `ci`, and `CI=true` /
`WHYCODES_CREDENTIAL_LANE=ci` does the reverse. Secrets stay in env.
`/cost` and `whycodes stats` may show the credential **name** only.

```toml
[providers.openai.credentials]
order = ["interactive", "ci"]
reserve = 0.10
env = { interactive = "OPENAI_API_KEY", ci = "OPENAI_CI_API_KEY" }
```

When the active model still cannot open a stream — a 429 after the named
credentials are used up, a 5xx, a network error or a timeout, each after the
normal retries — the turn switches to the next `session.fallback_models`
entry and stays there for the rest of that turn. The next turn starts on the
primary again. Auth and request errors (401, 400) never fall back. Each
entry needs a key: a model on the same provider reuses the active key, another
provider uses its config `api_key` or `<PROVIDER>_API_KEY`. Entries with no
key (for example an OAuth-only login on another provider) are skipped.

```toml
[session]
fallback_models = ["anthropic/claude-sonnet-5-5", "openrouter/qwen/qwen3-coder"]
```

`/cost` also shows an estimated USD total for the current run. Prices come
from the provider's model catalog when it publishes them (OpenRouter does)
or from `[pricing."provider/model"]` in USD per million tokens; config wins.
A step on a model with no known price is counted, never guessed, so the line
reads "at least ~$X" when some steps were unpriced. Cache rates default to the
input rate. The total starts at zero when a session is resumed.

```toml
[pricing."openai/gpt-4o"]
input = 2.5
output = 10.0
cache_read = 1.25   # optional
```

Long tool notes live at `agent://tools/<name>` (`read agent://tools/bash`).
The default tool schema keeps a one-line description.

`read` of a source file longer than 400 lines, with no `offset` or `limit`,
returns the file's outline instead of its first page: the declaration lines
`repomap` would keep (functions, types, classes, impls, headings), with their
line numbers, indentation and the usual content tags, then a line naming the
file's length and how to read a range. The tags work with `edit` as they do
after a normal read. `outline: false` always pages; `outline: true` outlines a
file of any length. Files `repomap` cannot map (other extensions, over 512 KB,
no declarations) page as before.

A command substitution is judged by what it runs, not by the command that
receives its output: `echo $(rm -rf ~)` is `catastrophic`, and so is the
same body inside backticks or nested substitutions.

Limits: an unrecognised command is treated as `safe` (the alternative is
prompting on every build). An obfuscated command can defeat a static
parser, which is why the catastrophic tier checks paths. This layer is
defence in depth, not a sandbox — the OS sandbox is the second lock.

### Scratch directory

`.whycodes/scratch/` in the project holds files the agent keeps for later:
background job logs (`<job-id>.log`), long tool outputs moved out of the
transcript (`artifacts/`), and files the agent writes to read again or to
show you (a download to inspect, a fixture, a script to re-run). Build and
test intermediates stay in the OS temp dir: `TMPDIR`, `TMP` and `TEMP` are
never changed. A path you name always wins over the scratch dir.

Every command the `bash` tool starts — foreground, background or
auto-detached, on every sandbox backend and shell — gets
`WHYCODES_SCRATCH`, the absolute path of the scratch dir of its working
directory. The directory is created just before the command runs; a `swarm`
worker in its own git worktree gets that worktree's scratch dir, and files under it are not merged back into the project.

`whycodes generate` leaves background jobs running when it exits, so a server
the task asked for still answers afterwards; it names them on stderr (`Left
running: bg-1 (pid 4242) ...`). The TUI stops its jobs when the session ends.

The first command in a project per WhyCodes process prunes the scratch dir
in the background: entries untouched for 7 days go first (a directory
counts as touched when anything inside it is), then the oldest entries until
the rest fits in 1 GiB. Symlinks are removed as links, never followed.
Nothing outside `.whycodes/scratch/` is deleted. Keep `.whycodes/` out of
version control (add it to `.gitignore`).

### Shell OS sandbox

Default `security.sandbox = "workspace"`. On Linux this uses
[bubblewrap](https://github.com/containers/bubblewrap); on macOS it uses
Seatbelt (`/usr/bin/sandbox-exec`, part of the system):

| Mode | Behaviour |
|---|---|
| `workspace` (default) | Project is read-write; the rest of the host is read-only; `/tmp` is a private tmpfs. Common toolchain caches (`~/.cargo`, `~/.npm`, …) stay writable. |
| `off` | Host shell with no namespace isolation (`bash -c` on Unix; on Windows Git Bash, the embedded shell, or `cmd.exe /C` — never WSL). |

On macOS there is no private `/tmp`: the temp directories (`/tmp`,
`$TMPDIR`) and `~/Library/Caches` stay writable, and everything else outside
the project is read-only.

Network is allowed inside the sandbox by default. Set
`sandbox_network = false` to cut TCP/UDP (`--unshare-net`; `deny network*` on
macOS). Dedicated
tools (`webfetch`, `websearch`) are unchanged by this flag.

```toml
[security]
bash_risk_threshold = "destructive"
sandbox = "workspace"                 # off | workspace
sandbox_network = true
sandbox_fallback = "allow"            # allow | deny (when bwrap is missing)
# network_allowlist = ["github.com", "crates.io", "*.npmjs.org"]
# network_denylist = ["tracking.example.com", "private"]  # private = loopback/LAN/metadata addresses
```

| Env | Effect |
|---|---|
| `WHYCODES_SANDBOX` | `off` or `workspace` |
| `WHYCODES_SANDBOX_NETWORK` | `0`/`1` |
| `WHYCODES_SANDBOX_FALLBACK` | `allow` or `deny` |
| `WHYCODES_SHELL` | Windows only: explicit host interpreter (Git Bash path, `cmd.exe`, `pwsh.exe`). WSL stubs are ignored. |
| `WHYCODES_NETWORK_ALLOWLIST` | comma/space-separated host patterns |
| `WHYCODES_NETWORK_DENYLIST` | comma/space-separated host patterns |

If `bwrap` is missing on Linux (or you are on Windows, which has no
backend yet), `sandbox_fallback = "allow"` warns and runs on the host;
`"deny"` fails the tool call.
This is not a multi-tenant security boundary — it reduces blast radius.

On Windows the host shell is **not** WSL. WhyCodes picks, in order:

1. `WHYCODES_SHELL`, when set (`pwsh.exe`, a Git Bash path, `cmd.exe`).
2. Git for Windows (`bash.exe` outside `System32` / `WindowsApps`).
3. The **embedded shell**: the `whycodes` binary itself, run as a child
   process (`whycodes __shell -c <command>`). It is a bash-compatible
   interpreter with bundled `cat cp cut diff env find grep head ls mkdir mv
   rm sed sort tail tee touch tr uniq wc which xargs`. Bundled names win over
   `PATH`, so `find` and `sort` never reach the DOS programs in `System32`;
   everything else (`git`, `cargo`, `npm`, `.cmd`/`.bat` scripts) runs from
   `PATH` as usual. The system prompt calls it "the whycodes embedded shell
   (bash-compatible)".
4. `cmd.exe /C`, only in a build without the embedded shell (`cargo build
   --no-default-features …`). The first `bash` result then carries a
   warning that says so and how to fix it.

Git for Windows is still the most complete option: the embedded shell has
no `awk`, `diff -r`, or the rest of the
MSYS userland, and a command that needs them fails with "command not
found". MSYS drive paths (`/c/Users/...`) are rewritten to `C:/Users/...`
for `cd` and the bundled file utilities only (when the drive exists), not
for arguments to external programs. After a subshell that changes
directory (`(cd sub && ./x)`), a relative program path resolves from the
subshell's directory until the next `cd`. A timeout ends the shell
and the programs it started, including those started with `&`.
Nothing else in WhyCodes needs Git for Windows: installing, the TUI, every
other tool and the sandbox fallback work without it. Linux and macOS
builds do not contain the embedded shell and always run `bash -c`.

### Secret redaction

Credential-looking values never leave the machine in a request. Before a
request goes to a provider, WhyCodes replaces them with placeholders
(`$$SECRET:<16 hex>$$`); when the model uses a placeholder inside a tool
argument (a `bash` command, a `write` body, an `edit`), the real value is
put back before the tool runs. The model can therefore route a secret it
never saw, and a transcript pasted into a bug report shows placeholders.

What is redacted:

- values of environment variables whose names contain `KEY`, `SECRET`,
  `TOKEN`, `PASSWORD`, `PASSWD` or `CREDENTIAL` (at least 8 characters, one
  token, not a path);
- known token shapes (`sk-…`, GitHub `ghp_…` / `github_pat_…`, Slack
  `xox…`, AWS `AKIA…`, Google `AIza…`, PEM private keys);
- the password in `scheme://user:password@host` URLs;
- `Bearer <token>` and `api_key=…` / `token: …` / `password=…` shapes in
  tool output.

Placeholders are keyed with a per-install secret (`secret-salt` in the data
directory), so the same value gets the same placeholder across sessions and
the prompt-cache prefix stays stable. Thinking blocks are left alone (their
signature covers the text). Turn it off with:

```toml
[security]
redact_secrets = false     # or WHYCODES_REDACT_SECRETS=0
```

### Network allowlist (HTTP tools)

Applies to `webfetch`, `websearch` / `mcp_websearch`, `github_issue` and
`github_pr`. Empty allowlist (default) means unrestricted; a non-empty
allowlist requires a host match; denylist always wins.

| Pattern | Matches |
|---|---|
| `example.com` | apex and any subdomain |
| `*.example.com` | subdomains only (not the apex) |
| `*` | any host |

Shell network stays binary (`sandbox_network`). Domain filtering does not
apply inside the sandboxed shell. If you set an allowlist and still want
search, include the provider hosts (`serpapi.com` and/or
`html.duckduckgo.com`).

### Web search engine

`websearch` uses SerpAPI when `SERPAPI_API_KEY` is set and DuckDuckGo HTML
otherwise. To use your own JSON search API, set the engine to `custom` and
map its response with JSON Pointers:

```toml
[websearch]
engine = "custom"            # serpapi | duckduckgo | custom (or WHYCODES_WEBSEARCH_ENGINE)
fallback = ["duckduckgo"]    # tried in order when the primary fails
[websearch.custom]
endpoint = "https://search.example.com/api"
method = "GET"               # POST sends the parameters as a JSON body
query_param = "q"
count_param = "n"            # optional
params = { lang = "en" }
headers = { Accept = "application/json" }
header_env = { "X-Api-Key" = "SEARCH_API_KEY" }   # value read from the environment
results_pointer = "/results"
title_pointer = "/title"
url_pointer = "/url"
snippet_pointer = "/snippet"
```

The network allowlist applies to `endpoint`; with an allowlist set, add the
endpoint's host. Redirects are not followed and each request times out after
20 seconds. Errors name the endpoint without its query string and never
quote the response body.

`[websearch.custom]` (endpoint, `headers`, `header_env`) and `custom` as an
engine are read only from the global config and the environment. A
project's `.whycodes/config.toml` that sets them is ignored for those keys,
with a warning in the log, so a cloned repository cannot point search at its
own host and send it your environment secrets. A project may still choose
`serpapi` or `duckduckgo` as `engine` and `fallback`. All keys: [config reference](config.md#websearch-websearchcustom).

### Hooks

```toml
[[hooks]]
event = "pre_tool"
match = "bash"              # tool name; `*`, `prefix*`, or `*suffix`
command = "echo checking $WHYCODES_TOOL_NAME"
block_on_failure = true     # non-zero exit refuses the tool (pre only)
timeout_secs = 30

[[hooks]]
event = "post_tool"
match = "*"
command = "logger -t whycodes \"done $WHYCODES_TOOL_NAME err=$WHYCODES_TOOL_IS_ERROR\""

[[hooks]]
event = "post_tool"
match = "edit"
command = "cargo clippy -q 2>&1 | tail -20"
feedback = true             # stdout is appended to the tool result
```

Environment: `WHYCODES_HOOK_EVENT`, `WHYCODES_TOOL_NAME`, `WHYCODES_TOOL_ID`,
`WHYCODES_TOOL_INPUT` (JSON, cut at 16K chars), `WHYCODES_SESSION_ID`, `WHYCODES_WORKING_DIR`,
and `WHYCODES_HOOK_TOUCHED_PATHS` (the paths named by the input: `path`,
`file_path`, `old_path`, `new_path`, `paths`, `files`; one per line; unset
when the call names none). Post-tool also sets `WHYCODES_TOOL_IS_ERROR`
(`0`/`1`) and `WHYCODES_TOOL_OUTPUT` (truncated). Hooks run after the risk
gate and permission prompt, before execution. `task` and `swarm` subagents run
the same tool hooks. With a `read` hook configured, reads are no longer
started early while the model is still streaming, so the hook sees every read.

Stdin carries the same event as one JSON object: `hook_event_name`, `cwd`,
`session_id`, and for tool hooks `tool_name`, `tool_use_id` and the full
`tool_input` (post-tool adds `tool_is_error` and `tool_output`; lifecycle
variables appear without their prefix, as `prompt` or `response`). Read it
when the input may be large.

Every hook runs with `WHYCODES_HOOKS_DISABLED=1` in its environment, so a hook
that calls `whycodes` itself gets a child that skips its own hooks instead of
recursing. Set the variable yourself to run a session without hooks.

A `pre_tool_transform` hook rewrites the call before any gate sees it:

```toml
[[hooks]]
event = "pre_tool_transform"
match = "bash"
command = "python rewrite_command.py"   # reads WHYCODES_TOOL_INPUT, prints JSON
```

When the hook exits 0 and prints a JSON object, that object replaces the tool
input; several matching hooks chain in order, each seeing the previous
output. A non-zero exit, empty output or non-object output keeps the input
(fail open, logged). The risk classification, shell and path rules, the
permission prompt and the `pre_tool` hooks then judge the rewritten call, so
a transform cannot smuggle a command past the gates. `task` / `swarm` workers
apply the same transforms.

Lifecycle events use the same `[[hooks]]` table:

| `event` | When | Extra environment | Block | `feedback` |
|---|---|---|---|---|
| `session_start` | Before the first turn of a session in this process (new or resumed) | — | no | added to the turn |
| `user_prompt_submit` | Before each user turn | `WHYCODES_PROMPT` | yes | added to the turn |
| `stop` | After a turn produced its reply | `WHYCODES_RESPONSE`, `WHYCODES_TURN_INPUT_TOKENS`, `WHYCODES_TURN_OUTPUT_TOKENS`, `WHYCODES_SESSION_INPUT_TOKENS`, `WHYCODES_SESSION_OUTPUT_TOKENS` | no | — |
| `pre_compact` | Before the transcript is compacted (auto, overflow, `/compact`) | — | no | — |
| `subagent_stop` | After a `task` / `swarm` worker finishes; `match` filters the agent type | `WHYCODES_SUBAGENT_TYPE`, `_GOAL`, `_SUCCESS`, `_OUTPUT` | no | — |

`match` is ignored for `session_start`, `user_prompt_submit`, `stop`, and
`pre_compact`. `feedback = true` appends a successful hook's stdout to the
user turn inside `<hook-context>` tags. A `user_prompt_submit` hook with
`block_on_failure = true` refuses the turn when it exits non-zero.

```toml
[[hooks]]
event = "session_start"
command = "git status --short | head -20"
feedback = true
```

`whycodes import` maps Claude Code's `SessionStart`, `UserPromptSubmit`,
`Stop`, `PreCompact`, and `SubagentStop` hooks to these events.

### Session notifications (Discord / Telegram)

Get a ping when a turn finishes or when the agent is blocked on a permission
prompt. Off until `on` is non-empty **and** at least one channel is set:

```toml
[notify]
on = ["turn_done", "need_input"]           # events to send
discord_webhook = "${DISCORD_WEBHOOK_URL}" # Discord Incoming Webhook
telegram_bot_token = "${TELEGRAM_BOT_TOKEN}"
telegram_chat_id = "${TELEGRAM_CHAT_ID}"
# timeout_secs = 8                         # per-channel HTTP timeout, 1–60
```

`${VAR}` values are read from the environment after config load, so a
committed project config never has to contain the secret. Env overrides
(`WHYCODES_NOTIFY_ON`, `WHYCODES_NOTIFY_DISCORD_WEBHOOK`,
`WHYCODES_NOTIFY_TELEGRAM_BOT_TOKEN`, `WHYCODES_NOTIFY_TELEGRAM_CHAT_ID`,
`WHYCODES_NOTIFY_TIMEOUT_SECS`) beat both config layers.

Sends are fire-and-forget: failures are logged, never surfaced to the agent
loop, and never block a turn. Discord URLs must be real Incoming Webhook URLs
(`https://discord.com/api/webhooks/…`); Telegram always posts to
`api.telegram.org`.

### Answering permission prompts from Telegram

With `telegram_control` on, a permission prompt in the TUI is also sent to
the Telegram chat with **Allow** and **Deny** buttons. The first answer
wins, from the terminal or from the phone, and the message is then rewritten
with the outcome (`Allowed.`, `Denied.` or `Answered in the terminal.`).

```toml
[notify]
telegram_bot_token = "${TELEGRAM_BOT_TOKEN}"
telegram_chat_id = "${TELEGRAM_CHAT_ID}"
telegram_control = true        # or WHYCODES_NOTIFY_TELEGRAM_CONTROL=1
```

- It needs no `on` event. With `need_input` in `on`, this message replaces
  the plain Telegram one for permission prompts; Discord and desktop
  notifications are sent as before.
- Only a button pressed in `telegram_chat_id` counts, and only for the prompt
  it was sent with. Use a private chat with the bot and its numeric id: in a
  group, every member can press the buttons.
- Whoever holds the bot token can read and answer the prompts. Treat it like
  an API key.
- `telegram_control` is read from the global config and the environment
  only. A project config that sets it is ignored, and one that changes the
  bot token or chat id turns control off for that project, so a cloned
  repository cannot route approvals to its own bot.
- Catastrophic shell commands stay refused and `deny` rules stay denied: the
  buttons answer the same prompt the `y` / `n` keys do, nothing more.
- Questions (the `question` tool) are not answered from Telegram, and neither
  are prompts in `--plain`, headless runs or sessions attached to a daemon.
- Several sessions and several `whycodes` processes can share one bot: the
  answers are passed through `<data dir>/telegram-control/`. The bot must not
  have a webhook set, and another program polling the same bot's updates
  would take the button presses.
- The TUI checks for an answer every 2 seconds while a prompt waits, and not
  at all otherwise.

### Desktop notifications

The TUI can raise a desktop notification through the terminal for the same
`on` events, without Discord or Telegram:

```toml
[notify]
on = ["turn_done", "need_input"]
desktop = true          # or WHYCODES_NOTIFY_DESKTOP=1
```

It fires only while the terminal window is not focused, so WhyCodes asks the
terminal for focus reports when `desktop` is on (and only then).
`need_input` covers permission prompts and `question` tool prompts;
`turn_done` sends the first line of the reply, or the error. Both include
background sessions. A turn you cancel yourself does not notify.

The notification is OSC 9 (iTerm2, WezTerm, Ghostty and others) or OSC 777
on `rxvt*` / `foot*` terminals, as `$TERM` reports them. Inside tmux it is
wrapped for passthrough, which needs `set -g allow-passthrough on` and
`set -g focus-events on`. Terminals that understand neither sequence ignore
it.

### Custom commands

Markdown files become slash commands named after the file, from
`.whycodes/commands/` and from a `commands/` directory next to the global
`config.toml`.

```markdown
---
description: Run tests
agent: build
---
Run the full test suite and summarize failures.
Focus on $ARGUMENTS.
```

`/test unit` sends the body with `$ARGUMENTS` replaced by `unit`.
`$1`, `$2`, … are also expanded.

### Shell plugins

External commands register as `plugin_<name>` (full profile or
`tool_search`). Two layouts, merged last-wins by tool name:

**TOML** — `~/.whycodes/plugins.toml` or `.whycodes/plugins.toml`:

```toml
[[plugins]]
name = "hello"
command = "echo hello $PLUGIN_ARG_INPUT"
description = "Demo plugin"
```

**Directory** — `$CONFIG/plugins/<id>/plugin.json` or
`.whycodes/plugins/<id>/plugin.json` (`manifest.json` is also accepted):

```json
{
  "name": "hello",
  "description": "Demo plugin",
  "command": "./run.sh"
}
```

Relative commands resolve against the plugin directory; the child starts
there. If `command` is omitted, `run` / `run.sh` / `plugin.sh` is used
when present. A `tools` array exposes several commands (`plugin_<name>_<tool>`
when there is more than one). `whycodes plugins` lists the merged set.

A project's own plugin files (`.whycodes/plugins.toml`,
`.whycodes/plugins/`) load only after `whycodes trust` in that project; see
[Project trust](config.md).

Args become `PLUGIN_ARG_<KEY>` environment variables. `PLUGIN_WORKSPACE` is
the session cwd. Config `[hooks]` stay the hook path — `hooks` in
`plugin.json` is reserved, not loaded.

**Plugin packages** — the portable layout (`plugin.json`, `skills/`,
`agents/`, shared folders such as `resources/`) works from the same
directories. Clone or copy the whole package, for example
`git clone <repo> ~/.whycodes/plugins/<id>`:

- `skills/<name>/SKILL.md` join the skill list. Project packages
  (`.whycodes/plugins/`) are also listed in the system prompt.
- `agents/*.md` personas become `task` subagent types. Your own
  `agents/` folders win on a name clash.
- A loaded skill names its folder and the package root, so paths such as
  `agents/zoom_out.md` or `resources/…` in the skill text resolve.
- A `plugin.json` without `command` / `tools` adds no shell tool.

A plugin with `"kind": "auth"` registers an OAuth spec instead of a shell
tool (`whycodes auth login`). Subscription-login plugins are **not** in
the default install; see [auth.md](auth.md).

### Interoperability

| Convention | Where |
|---|---|
| `AGENTS.md` project instructions | Repository root (also `CLAUDE.md`, `GEMINI.md`, Copilot, Cursor, Cline, Windsurf) |
| Project rule files | `.whycodes/rules/*.md`, also `.cursor/rules/*.mdc`, `.clinerules/*.md`, `.github/instructions/*.md`; loaded into the system prompt, readable as `read rule://<name>` |
| Markdown slash commands | `.whycodes/commands/`, also `.opencode/commands/` |
| MCP servers | `[mcp_servers]` in `config.toml`, tools as `{server}_{tool}` |
| Shell plugins | `plugins.toml` or `plugins/*/plugin.json` → `plugin_<name>` |
| Plugin packages | `plugins/<id>/skills/*/SKILL.md` → skills, `plugins/<id>/agents/*.md` → subagents |
| Auth plugins | `plugins/*/plugin.json` with `"kind": "auth"` → OAuth login |
| `allow` / `ask` / `deny` | `[permission]` in `config.toml` |
