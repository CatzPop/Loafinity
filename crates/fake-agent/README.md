# The fake agent
Plays Claude Code or an ACP agent from a script, so a test costs no tokens. `loaf-fake-agent --dialect claude|acp --dir <folder> [--script <file>] [--home <folder>]`,
or the same in the environment: `LOAF_FAKE_DIALECT`, `LOAF_FAKE_DIR`, `LOAF_FAKE_SCRIPT`, `LOAF_FAKE_HOME`. Other arguments are ignored and noted.

- `--dir`: `got.jsonl` (what it got), `chats/` (ACP's history), `crashed/` (which crashes are done). Several chats may share it.
- `--home`: stands for the user's folder. Claude's history is `.claude/projects/<folder>/<chat>.jsonl` in it. Left out: `<dir>/home`.
- A test in another crate: a program of its own whose `main` calls `loaf_fake_agent::main()`, because cargo doesn't build this one there.

## A script
All fields: `src/script.rs`. The first turn whose `when` is in the message plays; none fits: `You said: <message>`.
```json
{ "turns": [
  { "when": "make", "do": [
    { "think": "Let me see" },
    { "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true, "while_asked": [{ "crash": {} }] } },
    { "text": "done with {text}" } ] },
  { "when": "count", "do": [{ "count": { "to": 10000, "per_block": 100 } }] },
  { "when": "lost", "crash_at": "half_history" }
] }
```
`tokens`: `input` is what each answer of the model reads, and a turn has one more answer after each tool; `output` is of the whole turn.
Inside a tool (`while_asked`, `while_running`) no other tool or question can come.

A crash comes once per chat, so the chat goes on after a resume (`every_time` changes that).

## Counting
`tally::read` gives everything it got, `tally::count` how often one message **came in** and was **taken up**. "Never twice" is about taken up: a message that
came in and died before it reached the agent's history may be sent again, and must be. The history is written first, so an agent ended by force
between the two has the message in its history only.

## As the real ones, on purpose
- The same id sent twice is done twice. Claude's history has it once.
- Claude: a message that joined a turn is in the history as `attachment.source_uuid`, not as a `user` line with its `uuid`. Before it is taken up, only its text is there.
- An open approval leaves no trace after a crash. ACP counts its questions from 0 again in every run.
- `grok`: a no ends the turn, a second message lines up. Plain ACP: a no goes on, a second message is refused, and there are no message ids in the replay.

## Left as it is
- Never seen from the real ones, so made up: a stop with an approval open, Claude's question, its limit and sign-in errors, ACP's failed turn. Marked "not seen" in the code.
- A tool always asks if the script says so, whatever the permission mode. "Always" lasts until the process ends.
- A stop ends what runs, also the steps after a turn. A message that waits then still gets its turn; what the real ones do with it was not seen.
- One chat per process. A turn that ends with a tool, without a word after it, has fewer tokens in its pieces than in its result.
