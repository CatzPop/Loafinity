# What the agents really send

Research of 2026-12-26 for the core design. How sure each fact is:
- **[seen]** seen on this PC. **[catz]** what Catz Code's working code relies on today; not tried again for this file.
- **[source]** read in the agent's own source code. **[docs]** only from its official docs.

Nothing was installed and no test used a plan. So nothing about a live chat is [seen] yet.

## Side by side
| | Claude Code | Grok Build | OpenCode | Codex |
|---|---|---|---|---|
| Connection | own, JSON lines | ACP v1 | ACP v1 | own (app-server); an ACP adapter exists |
| On this PC | 2.1.354 [seen] | not installed [seen] | not installed [seen] | program not found, a login file is there [seen] |
| Approval choices | allow, allow with a remembered rule, deny with a reason | once, always, reject | once, always, reject | once, for the session, with a rule, more |
| Message during a turn | read in the same turn, held, or interrupts: our choice | waits in line; can be sent now, which ends the turn | refused with an error | can be added to the running turn |
| Resume by id | yes | yes | yes | yes |
| Token use | per turn | per turn, in its own fields | per turn, by a draft ACP rule | its own message |
| Plan limits | percent and reset time | its own extra request | none found | own request and message |

## Claude Code
- Started with `claude -p`, JSON lines in and out, and stays open for more messages. [docs, catz]
- **Approvals:** arrive as `control_request` / `can_use_tool`, answered with `control_response`. The flag Catz Code uses for it,
  `--permission-prompt-tool stdio`, isn't in the docs, which describe only the Agent SDK and an MCP tool. [catz] It could change
  in an update.
- **Message during a turn:** `priority` picks: `next` (default) is read in the same turn after the running tool calls, `later`
  waits for the end, `now` breaks in. [docs]
- **Sent twice or lost?** Each message can carry our own `uuid`, and the turn names the `uuid`s it answered. [docs] That tells us
  what arrived. The docs don't say that sending the same `uuid` twice is safe.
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
The source read is of 2026-09-29, so the program of today can differ.
- `grok agent stdio`; add `--no-auto-update`. Has a Windows version. [docs]
- **Sign-in:** in the browser with `grok login`. Then an `authenticate` request, with a method Grok lists itself. [docs]
- **Resume:** offers both load and resume, and keeps every chat on disk. [source, docs]
- **Message during a turn:** a second prompt waits in Grok's own line. With `sendNow` it stops the turn and goes first. [source]
- **Tokens:** in and out, cached and thinking tokens come with the end of a turn, in Grok's own `_meta` fields. [source]
- **Limits:** its own request `x.ai/billing`: percent used, the period, the plan's name. [source]
- **Models and effort:** listed for each chat and can be changed in it. [docs]
- **Permissions:** ask by default; also auto and always-approve, set per chat. [docs]
- **Plan:** The X Subscription includes Grok Build on every paid tier, and a little on Free; one weekly pool shared with Grok and
  Grok Bot. Older X Premium and SuperGrok plans go on, but the pages don't say plainly whether an old X Premium has it. [docs]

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
   it compares with the agent's history, and when it can't tell, it asks the user rather than sending again.
3. **A running chat must outlive the engine.** The agent talks only to the program that started it, so a small keeper program
   per chat must hold that line and write down everything. If the keeper dies too, the turn is lost but the chat can be resumed.
4. **Limits and token use are extras per agent.** The common part can't rely on them; Grok needs a small add-on on top of ACP.
5. **An open approval doesn't survive the agent's own death.** It must then show as gone, not as still waiting.

## To see for ourselves, once allowed
1. Claude, no tokens: the `initialize` answer.
2. Grok, no message: `initialize`, sign-in, model list and `x.ai/billing`.
3. Both, a few tiny messages: an approval, stop, a message during a turn, token use.
4. Both: end the agent in the middle of a turn, then resume it.
5. Both: does the agent's own history show whether our last message arrived?

## Sources
- Claude Code: https://code.claude.com/docs/en/headless, `/agent-sdk/typescript`, `/agent-sdk/streaming-vs-single-mode`, `/legal-and-compliance`
- ACP: https://agentclientprotocol.com
- Grok Build: https://docs.x.ai/build/overview, https://docs.x.ai/build/cli/headless-scripting, https://github.com/xai-org/grok-build (2bdd1d6)
- Grok plans: https://docs.grok.com/x-subscription/pricing, `/x-premium`, `/usage-limits`
- OpenCode: https://opencode.ai/docs/cli/acp/
- Codex: https://github.com/openai/codex (79245d0), `codex-rs/app-server-protocol`
