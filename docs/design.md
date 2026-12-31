# Core design

Short on purpose. What the agents do and how sure we are: `docs/agents.md`. What the app does: `docs/features.md`.

## The parts
```
window ─┐                        ┌─ keeper ── Claude Code
phone  ─┼── engine ── database   ├─ keeper ── Grok Build
test    │     │                  └─ keeper ── any ACP agent
program ┘     └── plug-ins
```
- **Keeper:** a very small program, one per running chat. It starts the agent, holds the line to it and writes every line down, both
  ways, before passing it on. It knows nothing about any agent, so it hardly ever has to change.
- **Engine:** one program without a window. Starts keepers, turns what agents say into common events, saves them, decides, answers.
- **Plug-in:** the part of the engine that knows one way of talking: `claude` and `acp`.
- **Window, phone, test program:** show and send commands. They never touch files, agents or the database.

## Events
Every plug-in turns its agent's messages into the same few events. Each has a chat and a number that counts up in that chat
(`seq`), and one that counts over all chats (`pos`), only used to catch up after a lost connection.

- turn: started, ended (finished, stopped, failed, cut off)
- text and thinking: live pieces for whoever is watching, saved once when a block is complete
- tool: started, output, ended, files changed
- approval or question: asked, answered, gone. The end of a turn doesn't close one, because work in the background may still wait for it;
  a stopped turn gives a "gone" for each. Its id holds the agent run, so a late "allow" can't land on a newer question
- message of the user: waiting, sent, taken up, answered, unclear
- tokens of a turn; limits of an account; title, model, effort, mode and folders changed; notice; agent ended

A message the plug-in doesn't know is saved as "unknown" and logged, never dropped. An unknown request from the agent is refused
politely, so the agent doesn't wait forever.

**States of a chat** follow from the events, and nothing else sets them: your turn, working, waiting, done, stopped, closed.

## Commands
The same for every agent and from every screen: `start`, `send`, `answer`, `stop`, `resume`, `close`, `delete`, `set` (model, effort,
permissions, extra folders), rename, areas (make, rename, remove, file a chat), projects (add, rename, order, remove), `looked`, pause all and
go on, settings of a screen (keep, read), add a picture, `list`, `watch`, `search`, `usage`, `agents`. Every command carries an id; the same id twice does it once.

- **A removed project is only marked.** Its chats, history and folder stay. Refused while a chat in it works, waits, is paused or wants the user, also
  while a message waits for its agent to start. It comes back by itself when a chat in it works or wants the user, or when the user goes on with one;
  every screen is told. So nothing that needs the user is ever hidden with it.
- **`looked`: the user has seen a chat up to an event,** for all screens. A chat is `unseen` when a turn ended after that, or its agent did in the middle of
  something or couldn't start. Not for a turn the user stopped, a chat the user closed, or an idle agent that is gone, as all are after a PC restart.
- **A pause stops the turn of every chat that works,** because an agent can't be frozen in the middle of one, and holds the messages that wait. It is kept
  per chat, so also over a restart. It leaves an open question alone: a stop would take that away. A question that comes before the stop
  went out stays too, and its turn then goes on. A message of the user, `resume` or closing the chat ends the pause of that chat.
  - `chats.paused` is 1 when only messages are held, 2 when a turn was stopped for the pause (`SavedChat::cut`), and 3 as long as that turn still has to
    end (`SavedChat::to_stop`): an engine that starts then stops it. 4 is 3 in a chat that was at 2.
  - `chats.stop` is the id of the stop meant for the turn that goes on, from before it goes out until that turn has ended. With `paused` 3 or 4 it is that of
    the pause, else the user's. So nobody has to guess who stopped a turn. A saved stop that isn't in the log goes out when the log is read, with that id,
    so it never goes twice. When Claude refuses it, or the agent asked something before the pause's stop went out, the turn goes on and the id is taken away:
    the next pause gives a new one.
    Claude can also say yes when it had no turn to stop yet, only a message on its way: that turn begins all the same, and the id is taken away too.
  - A stop of the user's that meets the next turn, because the one it was for ended just before, is saved again when it is read in the log.
    Not when the engine died in between and no screen asks again, or when it is in the log before that end: then a pause takes the turn for its own.
  - A turn for a message the agent had already when the stop came isn't stopped with it. The next pause of all chats does that.
  - **Going on** sends "go on" only to a chat whose turn was stopped for the pause, behind what waited. A turn the user was stopping stays stopped,
    also when an earlier one was stopped for the pause, and a "go on" that still waits is taken back then. The user's stop is the last word, even if it stopped nothing. When it
    isn't known yet whether the pause's stop got there, that still goes out if it has to: the turn is stopped once, and goes on once.
  - A turn that an agent begins by itself in a paused chat, as after work in the background, isn't stopped before the next pause of all chats.
- **Settings of a screen:** small values by name, for each kind of screen (`window`, `phone`). The engine keeps them and doesn't look at them.

## Database
One SQLite file in the user's app data folder. Only the engine opens it.

- Tables: agents, projects, areas (any depth), chats, events, messages, approvals, tokens, limits, settings, and a text index for search.
- Big outputs are kept compressed in their own table, so lists stay fast.
- Live pieces of text are not saved; the finished block is.
- **The key trick:** the new events and "read up to here" in the keeper's log are saved in one step. After a crash the engine reads on
  from that spot: nothing is lost, nothing is saved twice.
- **A plug-in remembers things** (a half-written block, an open approval, which reply belongs to which request), so it can't just start
  in the middle. After a restart the engine feeds it that agent process's whole log again from the start, and skips everything up to the
  read position. It goes by position and not by counting events, because a newer plug-in may make more or fewer events of an old line. If
  long logs make this slow, the plug-in's memory is saved together with the position instead.
- Before a new version changes the tables it copies the file. An older app refuses a newer file.
- A file that can't be read is never replaced by an empty one: the engine stops and says so.

## How a message is never lost or sent twice
1. The engine saves the message with an id of its own, then says "accepted".
2. It hands it to the keeper with that id. The keeper writes it down, then gives it to the agent. The same id twice: ignored.
3. The plug-in sees the agent take it up, and the message is marked so.

| What dies | What happens |
|---|---|
| Window or test program | Nothing; the engine works on |
| Engine | The keeper goes on and keeps writing. The new engine asks the keeper what it passed on, and reads on |
| Agent | The turn, or a message on its way, is marked cut off, so the chat shows as stopped, also while a message still waits; open approvals are gone. As soon as the end is seen the engine looks for the message id in the agent's own history (Grok tells it only on `resume`). Found: not sent again. Not there: it waits again, and goes out on `resume`. Can't tell: the chat asks the user. `resume` brings the chat back |
| Keeper, or the whole PC | The agent ends with it. What became of a message on its way is looked up as for the agent |

After a PC restart nothing starts by itself: chats show as stopped until the user continues them.

**The engine keeps the line of waiting messages itself.** Per agent it passes a message on at once (Claude) or at the end of the turn (Grok,
OpenCode). With "send now" the user can choose to break into the turn where the agent allows it.

**An approval is answered once.** The first answer counts; the other screen sees "already answered". Without an engine it just waits.

## Updates
- A keeper runs from its own copy of the program, so the app can be replaced while chats run.
- The language between engine and keeper has a number and stays tiny. A new engine speaks all older ones; a running keeper is never
  ended for an update.
- An engine that starts while an older one runs tells that one to quit and goes on with its chats. One that isn't newer ends again. While the
  old one stops all chats, any new one waits until it is gone. One with another history is never told to quit.
- The log of a run is removed seven days after its end. Until the end is in the history it is needed; after that only to look into a fault.
  A damaged one stays as long as its chat: it holds what couldn't be read.
- An engine that can't run listens for one more minute and tells everybody who connects why.
- For each chat the version of the agent is saved. A version we haven't tried gives a note in the log, not a block.

## Rules for plug-ins
1. A plug-in translates and nothing else: it opens no files, no database, and decides nothing. So it can be tested by feeding it a recording.
   Claude's history can only be read from its file: the plug-in says which file and what the text in it means, the engine reads it.
2. It says what the agent can do, asked from the agent where possible. The screens offer only that, and never guess.
3. Extras of one agent stay in a small add-on: Grok's limits are an add-on to `acp`.
4. **For others ACP is the plug-in format.** A user adds an agent with a name and a start command; the public ACP list gives a pick list.
   Whoever has an agent without ACP writes an ACP adapter for it, in any language. We need no plug-in format of our own.
5. The four permission words (ask first, edits ok, auto, plan only) are matched to each agent's own. No match: not offered.

6. We offer agents no file or terminal service, though ACP allows it. An agent does that itself, so it never waits for an engine that is away.

## How a window and a phone talk to the engine
- One language for all: commands in, answers and events out, as JSON. First a picture of everything, then only changes, with a number.
  After a lost connection: "I have up to 5120, and watch these chats"; the picture comes again, and of those chats only the missing events.
- A picture for the agent is handed over first and gets a name; the message then carries the name.
- A line has a largest length. The keeper cuts a longer one of an agent and marks it, so the engine can always read on.
- **On the PC:** a named pipe that only this user can open; whoever connects also checks that this user made it. On Mac and Linux a Unix
  socket in a folder only this user can enter. No port, nothing on the network.
- **Phone, later:** the same language over a web connection, off until switched on, only home network or Tailscale, with pairing. It gets
  fewer commands: it can't add agents or change start commands, because those run programs on the PC.
- A slow screen never holds up the engine: it is dropped and catches up when it connects again.

## Safe on other people's PCs
- Only the user's own settings say which program is started, never a file in a project.
- A new project folder asks once "do you trust this folder?", because agents run things a project sets up. So does an extra folder: Claude
  loads skills, commands, helpers and plugins from it, and doesn't ask by itself when we start it.
- We never read, show or store an agent's login. Sign-in happens in the agent's own program.
- The app says it when a chat costs extra money, as far as the agent tells: another company's model inside Grok, or an API key.
- Nothing is sent anywhere by the app itself.

## Riskiest parts, and the smallest test for each
1. **A chat outlives the engine.** Fake agent counts to 10,000 while the engine is ended by force 100 times. The saved history must hold
   every number once. Also end it in the middle of a text block and with an approval open.
2. **Never sent twice.** End the engine, the keeper or the agent by force at every step of sending. The fake agent counts what it got:
   never two, and every "unclear" shows up as a question.
3. **Keepers on each system.** Start the engine from a terminal, from another app and at login, then close that. The keeper must live, and no
   window may flash up. Known trap: Windows ends a program's children with it when they share a "job". On Linux a systemd service does the
   same to all it started. Mac and Linux have no "job" that ends the agent when the keeper is killed: see "Keepers on Mac and Linux".
   Windows, tested 2026-12-29 (`crates/keeper/tests/keeper/windows.rs`): no window comes up, not even for a moment, also when the agent is a `.cmd`.
   For the start at login:
   - **Not tested: a real login.** Only the user can sign out. An entry under the `Run` key is imitated by a program without a console that the desktop
     starts and that ends. Two programs that the desktop had started by itself at the last login were in no job, so a keeper should be free there.
   - **Task Scheduler**, tested with a real task that is started by hand: it holds the engine in a job that lets nobody go, so `start` says
     `free: false`. The keeper lives on all the same, when the engine ends and when the task is ended. But the agents of an engine that starts again
     don't share one memory limit with the old ones. So the `Run` key is the better place for the engine.
4. **One set of commands for two different agents.** Feed the recordings of the live chats of 2026-12-26 to both plug-ins: the same story
   must give the same events.
5. **Really any agent.** A third ACP agent runs with only a name and a start command.
6. **Agents change under us.** Parts of what we use are not in the docs (Claude's approval flag, its week limit and where its history
   file lies, Grok's limits). A
   small live check per agent says in a minute what no longer fits; a missing extra hides its part of the screen, no more.
7. **The database survives.** End the engine while it writes, fill the disk, damage the file: it never starts empty over old data.

## Keepers on Mac and Linux
A keeper gets a session of its own and belongs to the system, not to the engine. Out of a systemd service it is taken by systemd, before the agent
starts. A small watcher beside each keeper ends the agent when the keeper is gone. What can't be promised:
- **Logging out can end all chats**, as on Windows: a Mac ends what the user runs, and so does Linux where it is set to, or when the user's systemd ends.
- **A service without a systemd for this user**, or without its tool `busctl`: the keeper ends with the service. The engine is told (`Started::free`).
- **Keeper and watcher both killed by force** (`killall -9 loaf-keeper`): the agent only gets the end of its input, and has to end by itself.
- **A program with a session of its own** ends with the agent only while the one that started it still runs. If the agent ended first, or the program
  was sent away for good, it stays. An agent may start its commands that way (Node's `detached`), so one that crashes can leave a command behind.
- **What an agent starts as another user** (`sudo`) can't be ended by us.
- **A common memory limit only on Linux, and not everywhere there.** On a Mac nothing gives several programs one limit: agents only run below normal
  priority. On Linux the keepers of an engine lie in one systemd slice with a limit (`service` in `crates/keeper/src/unix/launch.rs`). There is none:
  - without a systemd for this user, or without `busctl`; and where only the system's own systemd may limit memory (cgroup version 1);
  - after a login without a desktop (SSH, a text screen), and on desktops that don't start apps through systemd. A keeper that the user's systemd takes
    ends with the last logout, and there it may live on without it: the chat is worth more.
- **What the Linux limit does is not what Windows does.** There a program is refused more memory and can say so. Here the system ends the biggest
  program in the slice, which can be that of another chat. Up to systemd 252 the rest of that chat ends with it. The keeper and what an agent sent away for
  good count too, and a quarter more may go to the disk (swap).
- An agent begins a moment before its first record is written, because only then is it known whether it can be started.
- On Linux the start of a program is worked out from the agent's own start and the time of its `Started` record. The keeper takes that time right
  at the start, not when a full disk lets it write the record. Only a clock that was set between then and the first turn or tool can still make
  `left_running` wrong.

An app from the Dock or a menu gets a short PATH, so the engine asks the user's shell for its own, once (`login_path` in `crates/keeper/src/unix/login.rs`;
the engine waits for it only where it looks for a program). What that doesn't cover, and `engine.log` then says why:
- The PATH stays as it is when the shell also writes something else, like a greeting, needs more than 8 seconds, or doesn't know `-ilc` (`tcsh`).
- What a tool like `direnv` or `mise` sets only when the shell shows its prompt is missing.
- It is asked once, also when that failed: a PATH that is changed later, or a shell that was only slow that time, counts after the next start of the engine.
- An engine that is killed within those 8 seconds leaves a shell that hangs behind. One that ends by itself takes it along,
  and starts no agent that waited for the shell: the next engine does. Only a shell
  that can't be started or ended within a second, as on a network drive that is gone, can stay behind: the engine doesn't wait for that.

## Build choices
- Rust; one workspace, small crates: `core` (events, commands, what a plug-in must offer), `pipe` (named pipes only this
  user can open), `keeper`, `store`, `agent-claude`, `agent-acp`,
  `engine`, `cli`, `fake-agent`, `trial`.
- SQLite built in, so nobody installs a database.
- For Windows, Mac and Linux (the user, 2026-12-27); Windows first. What differs per system stays in small files of its own, in `pipe` and `keeper`.
- **Claude's suggestion, for the user to confirm:** to save memory, an agent that has been idle for 30 minutes is ended and resumed with the
  next message. Never while it has work running in the background, or when the agent can't tell. Its chat stays as it was.
  Any doubt keeps it. What else keeps an agent, as built (`quiet` and `may_rest` in `crates/engine/src/runs.rs`):
  - A turn that was cut off, an open question, or a message, setting or answer still on its way.
  - A program it started for the user that still runs, like a server or a game. Its own helpers don't count: what began before its first turn.
  - Something the user allowed for this session only: the next agent would ask again.
  - Something it planned: a wake-up or a watch for 7 days, a plan that repeats for 31 days, a plan for one time for good.
- **Decided (step 41):** a setting that needs a new start (folders; in Grok also permissions) ends an idle agent also when one of the last three
  keeps it, because the user asked for the setting. The chat then shows a warning that names what is lost or has to wait. Refusing it would leave the user no way.
  Not known: whether Grok keeps an "always" when its chat is opened again, so nothing is said of that.
