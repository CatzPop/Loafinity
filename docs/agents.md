# What the agents really send

Research of 2026-12-26 for the core design. How sure each fact is:
- **[seen]** seen on this PC. **[catz]** what Catz Code's working code relies on today; not tried again for this file.
- **[source]** read in the agent's own source code. **[docs]** only from its official docs.

Live tests so far, with the user's OK: on 2026-12-26 four tiny Claude chats on Haiku and four tiny Grok chats on Grok 4.7; on 2026-12-29 about
fifteen of each through the engine and `loaf` (Claude Code 2.1.358, Grok Build 2.0.25). Whether an agent still fits: `loaf check claude`.

## Side by side
| | Claude Code | Grok Build | OpenCode | Codex |
|---|---|---|---|---|
| Connection | own, JSON lines | ACP v1 | ACP v1 | own (app-server); an ACP adapter exists |
| On this PC | 2.1.358 [seen] | 2.0.25 [seen] | not installed [seen] | program not found, a login file is there [seen] |
| Approval choices | allow, allow with a remembered rule, deny with a reason | once, always, reject | once, always, reject | once, for the session, with a rule, more |
| Message during a turn | read in the same turn, held, or interrupts: our choice | waits in Grok's line; `sendNow` ends the turn first | refused with an error | can be added to the running turn |
| Resume by id | yes | yes | yes | yes |
| After "deny" | goes on with the turn | ends the turn | not tried | not tried |
| Token use | per turn | per turn, in its own fields | per turn, by a draft ACP rule | its own message |
| Plan limits | percent and reset time | its own extra request | none found | own request and message |

## Claude Code
**Seen live, 2.1.354**
- `initialize` lists the models with their effort levels, before any message.
- An approval waits as long as we do. It carries the command, and rules to offer for "always".
- A message sent while an approval was open was read in the same turn, after the tool ran. The one result named both messages.
- Every message is reported as `queued`, `started` and `completed`, with our own `uuid` (`command_lifecycle`; not in the docs I read).
- Stop: the turn ended within 0.1 s, with an error result, and the text so far was kept. The `usage` of that result shows 0 tokens; the
  real ones are in its `model_usage_since_last_result`, per model, helpers included.
- Limits came by themselves in each chat that ran a tool: percent and reset time for 5 hours and week (`unifiedWindows`). The stopped
  chat got none.
- **Crash** (ended by force while an approval was open), then resumed: it did nothing by itself, and the open approval and its tool
  call were gone. Our message was already in Claude's own history file under our `uuid` right after the crash, before resuming. After
  `--resume` nothing is replayed to us, so that file is the only way to check.
- **The history file.** A message that started a turn is a `user` line with our id as `uuid`. One that joined a running turn is an
  `attachment` with our id as `source_uuid`, and then a `queue-operation` / `remove` with our id as `commandUuid`. Every message first
  gives an `enqueue`, without an id; `dequeue` has none either, and the `user` line came 28 ms after it. So a crash while a message waits
  leaves an `enqueue` that is never closed. The same message sent again under an `uuid` that is there already gets no second `user` line. No line always marks a new run: `derived-from` stood at each start in our tests, but it
  names the Claude chat that started this one, so a normal start may not have it. The times of the `queue-operation` lines do tell the runs apart.
- **The same message sent again with the same `uuid` was run again.** Claude doesn't stop doubles. But the engine can: look for the
  `uuid` in the history before sending again.

**Seen live, 2.1.358, through the engine**
- Questions (two at once, one with several answers), "send now", and changing model, effort and permissions in a running chat.
- "Always allow all edits": Claude tells of its new way of working, and the chat keeps it after a resume. A rule for a command goes in the project's
  `.claude/settings.local.json`.
- Work in the background: told when it begins and ends, and Claude begins a turn by itself after it. Helpers, and helpers of helpers: all their
  approvals come to us. **A stop between two turns doesn't end it**, though Claude says yes to it; closing the chat does. Grok the same.
- A message sent during a tool and then a stop: Claude keeps the message and gives it a turn of its own.
- Planned with `CronCreate`: **still there after `--resume`**, though the tool says it dies with Claude.
- Its MCP servers start with the program, before the first turn.
- **Ended by force while a command ran**: the command ended too, and after a resume Claude knew it was cut off and didn't run it again.

**From docs and Catz Code**
- **The types of all lines** are public: `sdk.d.ts` in the npm package `@anthropic-ai/claude-agent-sdk` (0.3.358 was read). [docs]
- Started with `claude -p`, JSON lines in and out, and stays open for more messages. [docs, catz]
- **Approvals:** arrive as `control_request` / `can_use_tool`, answered with `control_response`. The flag Catz Code uses for it,
  `--permission-prompt-tool stdio`, isn't in the docs, which describe only the Agent SDK and an MCP tool. [catz] It could change
  in an update.
- **Message during a turn:** `priority` picks: `next` (default) is read in the same turn after the running tool calls, `later`
  waits for the end, `now` breaks in. [docs]
- **Resume:** `--resume <id>`. A cut-off turn stays cut off until the next message, or goes on by itself with a setting. [docs]
- **Stop:** an `interrupt` request; the turn then ends with a result. [docs, catz]
- **Models and permissions:** the model list comes with the `initialize` answer, which costs no tokens. [catz] Model and permission
  mode can change in a running chat. [docs]
- **Limits:** `rate_limit_event`. The docs give one percentage and a reset time; Catz Code also reads `unifiedWindows` (5 hours,
  week), which the docs don't describe. [docs, catz]

**Rules when other people use the app** [docs: Claude Code, "Legal and compliance"]. Not legal advice; read again before a release.
- Each user signs in with their own account, in Anthropic's own sign-in. We never offer, collect or store a Claude login.
- We run Claude Code unmodified, and don't switch off any of its sign-in methods.
- Running Claude Code inside a product means agreeing to Anthropic's Commercial Terms.
- We may say in plain text that the app runs Claude Code; no Anthropic name or logo in ours.

## ACP, the shared standard
- JSON-RPC lines over the program's input and output. The agent says at `initialize` what it can do. [docs]
- Version 1 is what Grok Build [source] and OpenCode [docs] speak. **It has no way to send a message again safely, and none to
  send one during a turn.** Version 2, a preview, adds both: a key that stops doubles, and messages at any time. [docs] So our
  design should look like version 2 and cope with version 1.
- `session/load` brings a chat back and replays its history; `session/resume` brings it back without. [docs]
- When a turn is cancelled, we must answer every open approval as cancelled. [docs]
- `usage_update` gives context size and cost. There is no standard for plan limits. [docs]
- A public list has 46 agents with how to start each: Grok Build, Gemini, Copilot, Cursor, Goose, Qwen, and adapters for Claude and
  Codex. [seen: `cdn.agentclientprotocol.com/registry/v1/latest/registry.json`] The app could offer it as a pick list.

## Grok Build
Started with `grok --no-auto-update agent --no-leader stdio`. Has a Windows version; nothing was left running after a chat ended.

**Seen live, 2.0.25**
- **Sign-in:** the user runs `grok login` once. After that `authenticate` with the method Grok names as its default (`cached_token`).
- **Models:** the full list comes after sign-in, 60 of them, also Claude and GPT. xAI bills those as extra, outside the plan. [docs]
  So the app must mark them. Effort levels are listed per model.
- **Approvals:** the standard ACP request with the command in it: once, always, reject. **Reject ends the turn**; Claude goes on.
- **Message during a turn:** waits in Grok's own line, which it reports. With `_meta.sendNow` the turn stops and the message goes next.
- **Stop:** 0.1 s, text so far kept, no token count for that turn.
- **Tokens:** with the end of each turn: in, out, cached, thinking, per model.
- **Limits:** `_x.ai/account/usage`: plan name, percent of the week, reset time, extra spending. Found by trying names; it is not in
  the docs, so it can change. The older `x.ai/billing` is gone.
- **Crash** (ended by force with an approval open), then `session/load`: it replays the history, says the turn was interrupted, does
  nothing by itself, and the approval is gone.
- **Our own message id comes back:** we send `_meta.promptId`, and the replay gives it as `messageId`. So the engine can see whether
  a message arrived. **The same id sent again was run again**, as with Claude.
- It read the project's instruction file and started the MCP servers set up on this PC, though we passed none.

**Seen live, 2.0.25, through the engine**
- Its own questions (`_x.ai/ask_user_question`), and changing model and effort in a running chat. It has no "edits ok".
- **"Always" is forgotten** when the chat is opened again, both for edits and for commands.
- **Work in the background**: `task_backgrounded` and `task_completed`, for helpers `subagent_spawned` and `subagent_finished`. After it Grok **begins a
  turn by itself**: `queue/changed` names it with an id that isn't ours, and `turn_completed` ends it, tokens included.
- A helper has a session of its own. Grok asks for its tools in ours, but tells how they ended only in the helper's.
- It named no tool for planning turns, so nothing is lost when an idle Grok is ended.
- **Ended by force while a command ran**: as with Claude.

**Only from docs or source**
- Auto and always-approve can be set per chat with `_meta`. [docs] The live chat listed only the modes Agent, Plan and Ask. [seen]
- The public source (2026-09-29) is of another build than the installed one; it was wrong about sign-in and limits. Don't build on it.
- The X Subscription includes Grok Build on every paid tier; one weekly pool shared with Grok and Grok Bot. [docs]

## OpenCode [docs]
- `opencode acp`. Load, resume, close, delete; models, effort and mode as options.
- **Refuses a second message during a turn**, so the engine must hold it.
- Free to use with a local model. This PC's graphics card has 8 GB [seen], so only small models fit.

## Codex
The user has no access. The program is not on the path, and `~/.codex/auth.json` is from 2026-12-09. [seen]
- App-server has `turn/start`, `turn/steer` (adds to the running turn), `turn/interrupt`, `thread/resume`, approval requests for
  commands and files, `thread/tokenUsage/updated` and `account/rateLimits/read`. Messages can carry our own id. [source]
- The ACP list has `codex-acp`, so Codex can come in through the ACP plug-in first. [seen in the list; not tried]

## What this means for the design
1. **The engine owns the line of waiting messages.** Every agent handles a message during a turn differently, and one refuses it.
2. **"Nothing sent twice" can't be promised by the agent.** The engine writes each message down before sending it. After a crash
   it compares with the agent's history (works for Claude and Grok, seen), and when it can't tell, it asks the user rather than sending again.
3. **A running chat must outlive the engine.** The agent talks only to the program that started it, so a small keeper program
   per chat must hold that line and write down everything. If the keeper dies too, the turn is lost but the chat can be resumed.
4. **Limits and token use are extras per agent.** The common part can't rely on them; Grok needs a small add-on on top of ACP.
5. **An open approval doesn't survive the agent's own death.** It must then show as gone, not as still waiting.

## Still to see for ourselves
- Grok: auto and always-approve over ACP; images; its finished plan.
- OpenCode, or another ACP agent, added with only a name and a start command.

## Sources
- Claude Code: https://code.claude.com/docs/en/headless, `/agent-sdk/typescript`, `/agent-sdk/streaming-vs-single-mode`, `/legal-and-compliance`
- ACP: https://agentclientprotocol.com
- Grok Build: https://docs.x.ai/build/overview, https://docs.x.ai/build/cli/headless-scripting, https://github.com/xai-org/grok-build (2bdd1d6)
- Grok plans: https://docs.grok.com/x-subscription/pricing, `/x-premium`, `/usage-limits`
- OpenCode: https://opencode.ai/docs/cli/acp/
- Codex: https://github.com/openai/codex (79245d0), `codex-rs/app-server-protocol`
