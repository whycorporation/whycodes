# Prompt cache

> Status: Implemented · Updated: 2027-01-02

"Prompt cache" in this codebase means the provider-side reuse of an already
processed request prefix. Only the Anthropic Messages provider gets explicit
`cache_control` breakpoints; every other provider relies on whatever implicit
prefix caching it offers, and gets the conversation id as a routing hint where
it has a place for one (§1). The agent's job is to
keep the prefix byte-stable across the steps of a turn and across turns:
message-independent text goes in the system prompt, per-turn material rides on
the last user message. Everything below is read from the code; unconfirmed
details say "not verified".

## How it works

### 1. Per provider family

| Family | Explicit markers | Cache usage reported | Where |
|---|---|---|---|
| Anthropic Messages (`anthropic` provider, `crates/llm/src/providers/anthropic.rs`) | yes, when `request.use_prompt_cache` (`anthropic.rs:311-316`) | `cache_creation_input_tokens` / `cache_read_input_tokens` as `StreamEvent::CacheUsage` | `crates/llm/src/cache.rs` |
| OpenAI-compatible chat (`openai`, `openrouter`, `groq`, `together`, `deepseek`, `mistral`, `xai`, `custom`, `copilot`) | none; a conversation id, see below | `prompt_tokens_details.cached_tokens` (DeepSeek `prompt_cache_hit_tokens`) is split out of `prompt_tokens` into `cache_read` (`split_prompt` in `crates/llm/src/openai_compat.rs`) | implicit prefix caching only |
| Codex Responses | none; `prompt_cache_key` in the body | `input_tokens_details.cached_tokens`, split out of `input_tokens` the same way (`events_for_payload` in `crates/llm/src/providers/codex.rs`) | implicit prefix caching only |
| Google / Code Assist / Antigravity, Ollama | none | none (`google.rs:113-114`, `codeassist.rs:807-808`, `ollama.rs:327-328`) | implicit only |

Implicit caches live per server, so a request only hits when it reaches the
server that saw the conversation before. `LlmRequest::session_key` (the session
id, set by `build_request`; none for side calls) goes out as the hint each
provider documents. `LlmRequest::cache_session` withholds it when
`use_prompt_cache` is off:

| Provider | Hint |
|---|---|
| `openai` at api.openai.com, Codex Responses | `prompt_cache_key` in the body |
| `openrouter` | `session_id` in the body |
| `xai` | `x-grok-conv-id` header |
| `custom`, and `openai` at another base URL | `x-session-id` header (an unknown header is ignored, an unknown body field may be rejected); a configured header of that name wins |
| `groq`, `together`, `deepseek`, `mistral`, Google, Ollama | none |

`LlmRequest::use_prompt_cache` is read by `cache_session` and by the Anthropic
body builder.

### 2. Anthropic breakpoints (`apply_anthropic_cache_policy`)

`crates/llm/src/cache.rs:103-190`, with `CacheConfig::default()`
(tools + system + messages); at most 4 markers:

```
tools[ last ]              cache_control: ephemeral      (cache.rs:110-120)
system  (string -> [ {text, cache_control} ])            (cache.rs:122-145)
messages[ last role=user ] last text part (or last part)
messages[ the role=user before it ]  same
```

The wire order is `tools`, `system`, `messages`; a byte change in tools
invalidates everything after it. `Role::Tool` messages become wire role
`user` (`anthropic.rs:324-331`), so "latest user message" on the wire is
usually the latest tool-result message mid-turn: the third breakpoint moves
forward with every step, which is the intended "cache up to here" marker. The
fourth one sits where the previous request wrote its entry: Anthropic looks
back only about 20 blocks from a marker, and a step with ten parallel calls
adds more than that.
`CachePolicy::None` exists (`cache.rs:21-35`) and maps from
`session.prompt_cache = "none"`.

### 3. What the request is made of, in order

`Session::build_request` (`crates/session/src/session.rs:928-950`) copies
`system_prompt`, `messages` (after `pairing::paired_messages` repair and
`path_runs::headed_messages`, which writes the path of a run of search hits
once; a pure function of the text, so the prefix stays the same) and the
step's tool definitions, with `use_prompt_cache: true`. The agent then
overrides the flag (`turn.rs:277`), appends per-turn suffixes, and attaches
thinking parameters.

**System prompt** — rebuilt by `refresh_session_memory` before each
non-trivial user turn (TUI `crates/tui/src/run/persist.rs:284-314` via
`prepare_turn`, `crates/tui/src/run/mod.rs:4418-4428`; REPL
`crates/cli/src/cmd/helpers.rs:541-571`). Layers, top to bottom:

1. Role prompt: `AgentInfo.system_prompt` or `crates/agent/prompts/<agent>.txt`
   (`Agent::system_prompt_for`, `crates/agent/src/agent/mod.rs:1137-1147`).
2. Provider/model overlays, each as `# <label>` (`with_prompt_overlays`,
   `mod.rs:1109-1127`; `[system_prompt_overlays]` config).
3. `# Project Instructions (…)` + `# Additional instructions (…)`:
   `AGENTS.md` and sibling instruction files from the project dir up to the
   git root (`crates/agent/src/context_files.rs:20-29`, `154-168`, `172-184`).
4. `# Skills` catalog, names + descriptions (`crates/skill/src/registry.rs:99-108`).
5. `# Custom agents` catalog (`crates/agent/src/custom_agents.rs:157-163`).
6. `# Environment`: `Today's date`, platform, shell, working directory
   (`with_runtime_context_in`, `mod.rs:1159-1181`).
7. `# Auto Memory`: the capped `MEMORY.md` index, query-independent
   (`with_project_memory(..., None)`, `helpers.rs:566`;
   `crates/memory/src/service.rs:494-512`).

Nothing query-dependent is in the system prompt: recalled facts, code RAG and
`# Past sessions` are built by `recall_turn_context` and stored in
`session.turn_context` (`service.rs:689-725`; `helpers.rs:567`).

**Tools** — `Agent::step_tools` (`turn.rs:22-34`): the executor's memoized
definitions for (permission fingerprint, profile, activated extras), sorted by
name, minus `swarm` when disabled. Trivial first prompts send no tools at all
(`tools_free_chat`, `turn.rs:120-122`, `189-193`). MCP tools are registered
as ordinary tools (`crates/agent/src/mcp_load.rs:134-139`) and, under the
default `core` profile, are deferred like every non-core tool
(`crates/tools/src/profile.rs:53-67`); they enter the array only after
`tool_search select` or with `tool_profile = "full"`. There is no deferred-tool
list in the system prompt: the catalog is returned by `tool_search list`
(`crates/agent/src/agent/dispatch.rs:308-340`); `prompts/build.txt:45` only
mentions `tool_search`.

**Messages** — the session history. Model-only text for a turn is pinned
to that turn's prompt (`Session::pin_prompt_suffix`, keyed by the message's
`created_at`) and re-applied by `build_request` to the same message on every
later request, never stored in the message itself:

- `turn_context` recall block `<recalled-context>…</recalled-context>`.
- Intent posture `<whycodes_intent confidence=… kind=…>`
  (`crates/agent/src/intent.rs`).
- Magic keyword notice `<whycodes_keyword name="ultrathink"|"orchestrate">`
  (`crates/agent/src/magic_keywords.rs`).

The three are joined once at turn start (`turn.rs`). A recovery note,
steering or a later turn adds messages after the prompt without moving the
suffix, so every request starts with the previous one. If compaction removes
the prompt, the suffix is pinned again to the latest prompt; a prompt with no
`created_at` (an old resumed transcript) gets it on the request copy, on the
latest user message, as before.

Hook feedback (`<hook-context>`) is different: it is written into the stored
user message before the first step (`crates/agent/src/agent/lifecycle.rs:70-87`).

### 4. Cache-miss detection and the status line

Per step the loop folds `StreamEvent::CacheUsage` into `turn_usage`
(`turn.rs:589-594`; `Usage::absorb_stream_cache`, max-fold,
`crates/core/src/types.rs:266-275`). After the stream, `note_cache_read`
(`mod.rs:1387-1399`) stores this step's `cache_read_input_tokens` per session
id and compares with the previous step's; `cache_miss_notice`
(`crates/agent/src/cache_watch.rs:134-145`) emits
`Prompt cache miss: Xk tokens sent uncached (last step read Yk from cache)`
when the previous read was ≥ 2 048, this read is under a quarter of it, and
`input + cache_creation` ≥ 2 048. It is logged and sent as `TurnEvent::Status`
(`turn.rs:690-693`). The Anthropic provider, and OpenAI-compatible chat and
Codex (which report `cached_tokens`), fill the cache fields, so the notice can
fire on any of them; Google and Ollama never do.

### 5. `/fresh`

`Agent::skip_prompt_cache_next` sets a one-shot flag (`mod.rs:543-547`);
`run_turn_steps` swaps it off at turn start (`turn.rs:109-111`) and sends
`use_prompt_cache = false` (`turn.rs:277`) — on Anthropic, no `cache_control`
at all for that turn's steps — and also bypasses the response cache
(`turn.rs:353`). The miss notice is suppressed for that turn (`mod.rs:1395-1397`).
Slash handlers: `crates/tui/src/run/slash.rs:366-372`,
`crates/cli/src/cmd/run.rs:988-991`.

### 6. Keep-alive (`cache_warm_minutes`)

`Agent::cache_warm_job` (`crates/agent/src/agent/cache_warm.rs:40-103`)
rebuilds the last step's request (same tools, system prompt, pinned suffixes,
thinking settings), truncates the messages to the last non-assistant one,
opens a stream through `LlmTransport::stream` and hangs up on the first event
that is not `Usage`/`CacheUsage`. It returns `None` when prompt caching is
off. `warm_due` (`cache_warm.rs:24-34`) fires every `WARM_EVERY = 270 s`
while the idle time is under the window. Callers: TUI `maybe_warm_cache`
(`crates/tui/src/run/mod.rs:5118-5142`, skipped while a turn runs) and the
daemon `crates/server/src/keep_warm.rs`. Usage and price are folded into the
session (`record_cache_warm`, `cache_warm.rs:106-115`).

### 7. Preconnect

`whycodes_llm::preconnect::spawn` (`crates/llm/src/preconnect.rs:59-75`) does a
bare `GET` of the endpoint origin through the shared client, once per origin
per 90 s, 10 s timeout, draining ≤ 64 KiB so HTTP/1 can pool the socket. The
TUI triggers it on keystrokes when the input is non-empty, not a slash command,
not attached to a daemon and `session.preconnect` is on
(`crates/tui/src/run/mod.rs:2309-2315`, `6198-6201`; `Agent::preconnect`,
`mod.rs:465-469`). It warms the TCP/TLS connection, not the provider cache.

### 8. Tool definitions cache (`defs_cache`)

`ToolExecutor::get_definitions_profile_extra`
(`crates/tools/src/executor.rs:168-203`) memoizes the `Arc<[ToolDefinition]>`
per `DefsCacheKey { perm fingerprint, profile, sorted extra }` so a step does
not rebuild JSON schemas; `register` / `register_as` clear it
(`executor.rs:115-129`). It saves CPU only; the bytes sent are the same
whether or not it hits.

### Audit: dynamic content before the stable prefix

Phase 2 deliverable. "Prefix" = Anthropic wire order `tools → system →
messages[..last user]`. For implicit-caching providers the same order applies
without markers. Each row: what can differ between two consecutive steps or
turns of one session, where it sits, and what it invalidates.

| # | Block | Position | Changes when | Evidence |
|---|---|---|---|---|
| 1 | Tool definitions | before system (first on the wire) | `tool_search select` activates a deferred tool mid-turn → next step's array differs; `load_mcp` replaces the executor; permission set or profile change (`/agent`); `swarm` toggled; first-turn `tools_free_chat` sends `[]` then later turns send tools | `turn.rs:22-34`, `dispatch.rs:350-357`, `mod.rs:1026-1043`, `turn.rs:120-122` |
| 2 | `# Environment` — `Today's date` | inside system | date rollover at local midnight: the prompt is rebuilt before each non-trivial turn and `with_runtime_context_in` formats `chrono::Local::now()` | `mod.rs:1159-1181`, `helpers.rs:563-566` |
| 3 | `# Project Instructions`, `# Skills`, `# Custom agents` | inside system | the files on disk change (disk walk on every rebuild); a nested dir's instructions are **not** here — they follow the `read` that reached the directory as an agent note (`nested_instructions_for`) precisely to keep this stable | `context_files.rs:20-29`, `turn.rs:1063-1090` |
| 4 | `# Auto Memory` index | end of system | `/remember` or a model switch. A fact saved by retain during the conversation does not change it: a turn whose rebuilt prompt differs only in this index keeps the old prompt (`only_index_changed`), and recall finds the new fact | `service.rs`, `refresh_session_memory` |
| 5 | Provider/model overlays, role prompt | top of system | `/models`, `/agent`, model plan routing | `mod.rs:1099-1127`, `helpers.rs:562-563` |
| 6 | Old tool results, in place | middle of messages | `truncate_large_tool_results` every step (first time a body exceeds the cap), `prune_old_tool_results` once the context is three quarters full, `apply_rewind`, compaction | `turn.rs:212-221`, `session.rs:1109-1208`, `turn.rs:863-869` |
| 7 | Pinned turn suffix (`<recalled-context>`, `<whycodes_intent>`, `<whycodes_keyword>`) | appended to the turn's prompt at request time | stable: re-applied to the same message on every step and turn; changes only when compaction removes the prompt and it is pinned again | `session.rs` `pin_prompt_suffix` / `build_request`, `turn.rs` |
| 9 | `cache_control` on the latest wire-user message | last message | moves forward every step by design | `cache.rs:147-190` |
| 10 | Compaction carrier | rewrites the whole message list | any compaction | `session.rs:1295-1361` |

Not in the prefix (safe): hook feedback is stored once in the message
(`lifecycle.rs:70-87`); the `Role::Tool` → wire-user conversion is
deterministic; thinking parameters are top-level body fields, not blocks
(`crates/agent/src/thinking_acc.rs` `attach_thinking_request`, not verified
whether every provider ignores them for caching).

Mitigations already in place: trivial prompts keep the previous system prompt
byte-stable and clear `turn_context` (`helpers.rs:548-558`); nested
instructions go to tool results; recall rides on the user message instead of
the system prompt (`service.rs:689-694` quotes the measured cost of the
alternative).

### Secret placeholders

With `[security] redact_secrets` (default on) `LlmTransport::outgoing`
(`crates/llm/src/transport.rs`) rewrites every request before it leaves:
registered secrets and known token shapes become `$$SECRET:<hex>$$`
(`crates/llm/src/secrets.rs`). The placeholder is an HMAC of the value under
a per-install key, so it is the same on every step and every session and
the cached prefix is unaffected. The stored session keeps the real values;
only the outgoing copy changes, and a changed message slice is rebuilt
(`redact_request` returns the original `Arc` when nothing matched).

## Configuration and overrides

| knob | where | effect |
|---|---|---|
| `prompt_cache` (`"auto"` default; `none`/`off`/`false`/`0`) | `[session]`, `crates/config/src/types.rs:1347-1349`; parsed `mod.rs:623-630` | `off` → `use_prompt_cache = false` on every request; Anthropic sends no markers; keep-alive disabled |
| `/fresh` | slash command | one turn without markers and without response-cache lookup |
| `cache_warm_minutes` (default 0) | `[session]`, `types.rs:1350-1354` | idle keep-alive window; TUI and daemon |
| `preconnect` (default true) | `[session]`, `types.rs:1382-1385` | background origin dial while typing (TUI only) |
| `tool_profile` (`core` default / `full`) | `[session]`, `types.rs:1343-1346` | size and stability of the tools block |
| `response_cache` (`"auto"` / `off`) | `[session]`, `types.rs:1379-1381` | process-local text replay for tools-free requests (`crates/llm/src/response_cache.rs`); unrelated to the provider cache |
| `[memory] enabled`, `auto_inject` | config | whether `turn_context` is built at all |

No knob changes the breakpoint layout (`CacheConfig::default()` is hard-coded
at `anthropic.rs:313-315`), the 270 s keep-alive cadence, or the miss-notice
thresholds.

## Implementation files

- `crates/llm/src/cache.rs` — `CachePolicy`, `CacheConfig`, `apply_anthropic_cache_policy`.
- `crates/llm/src/providers/anthropic.rs` — `build_body` applies the policy; usage events carry cache counts.
- `crates/llm/src/openai_compat.rs` — `split_prompt` turns subset `cached_tokens` into an additive cache read; `providers/codex.rs` does the same for Responses.
- `crates/session/src/session.rs` — `build_request`, `set_system_prompt`, in-place tool-result rewrites.
- `crates/agent/src/agent/mod.rs` — `append_request_user_suffix` (unstamped-prompt fallback), `note_cache_read`, `skip_prompt_cache_next`, `preconnect`, system prompt layering.
- `crates/agent/src/agent/turn.rs` — flag handling, suffix injection, usage fold, miss notice.
- `crates/agent/src/cache_watch.rs` — `cache_miss_notice`.
- `crates/agent/src/agent/cache_warm.rs`, `crates/server/src/keep_warm.rs`, `crates/tui/src/run/mod.rs` (`maybe_warm_cache`) — keep-alive.
- `crates/llm/src/preconnect.rs` — origin dial.
- `crates/memory/src/service.rs` — `inject_parts`, `recall_turn_context`, `apply_memory_prompt`.
- `crates/agent/src/context_files.rs`, `crates/skill/src/registry.rs`, `crates/agent/src/custom_agents.rs` — system prompt catalogs.
- `crates/tools/src/executor.rs` — `defs_cache`, `deferred_catalog`.
- `crates/cli/src/cmd/helpers.rs`, `crates/tui/src/run/persist.rs` — `refresh_session_memory`.

## Known limitations / not enforced

- Nothing asserts the prefix is stable: no hash of (tools, system) is kept
  between steps, so the only signal is the after-the-fact miss notice, and
  only on Anthropic.
- Rows 1, 7 and 8 of the audit are self-inflicted misses that the code does
  not avoid: a tool activation, a mid-turn user message, or simply the second
  step of an intent-annotated turn.
- The date line guarantees at least one full miss per day per session.
- The system prompt is rebuilt from disk before each non-trivial turn; any
  change to an instruction file or skill invalidates the whole history. A
  changed `MEMORY.md` index waits for the next rebuild (audit row 4).
- Cache usage from keep-alives is folded into the session totals; a keep-alive
  that lands while the provider has already evicted the prefix pays a full
  write (not verified against provider billing).
- Keep-alive requests inherit `step_tools()` at send time, so an activation
  after the last turn makes the keep-alive write a *different* prefix than the
  one the next turn will send (not verified in practice).
- OpenAI-compatible providers may cache implicitly, but the agent cannot see
  it and `/cost` shows no cache columns for them.
- Subagent requests use the session default `use_prompt_cache: true`
  (`session.rs:947`) and a system prompt that embeds query-dependent recall
  (`crates/agent/src/subagent.rs:230-237`), so worker prefixes are
  per-task.

## Related

- [`../guide.md#slash-commands`](../guide.md#slash-commands) — `/fresh`, the "Prompt cache miss" line, `cache_warm_minutes`, `preconnect`.
- [`../guide.md#memory`](../guide.md#memory) — note: it says semantic facts are injected into the system prompt; the code puts recall on the user message (`service.rs:689-694`).
- [turn-loop.md](turn-loop.md) — request assembly (§5) and events.
- [compaction.md](compaction.md) — in-place rewrites and carriers.
- [retry.md](retry.md) — retries re-send the same request bytes.
- [permission-gate.md](permission-gate.md), [mcp-lifecycle.md](mcp-lifecycle.md) — tool list changes.
- [`../knowhow.md`](../knowhow.md).
