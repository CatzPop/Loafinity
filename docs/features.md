# Loafinity: feature list

Corrected 2026-12-26 from the draft in the old app (`F:/Catz Code/docs/rebuild/features.md`).
"Today" means Catz Code, which stays Claude only and stays in use beside this app.

**The aim:** one app, written from scratch in Rust, that can run any AI agent the user wants to use.
**For whom:** other people too, not only the user (2026-12-26). Nothing may depend on this one PC, and everybody signs in to
their own agents, in the agent's own sign-in. Rules per agent: `docs/agents.md`.

**How "any agent" works**
- Every agent connects through a plug-in. The engine, history and window know nothing about one particular agent.
- An agent that speaks ACP (a shared standard for controlling agents) should need no new code: the user gives its name and start
  command. A goal, not proven yet: signing in, for one, can differ per agent.
- An agent with its own way of being controlled gets its own plug-in. Claude Code is the first.
- An agent that no program can control can at best be shown in a terminal, without approval buttons or token counts.

**Tested with real chats:** Claude Code and Grok Build, which the user has access to. Then OpenCode with an open source model.
**Supported but not tested live:** Codex and others. They must say so in the app until someone has tried them.

**How to read it**
- **Keep**: same behaviour, new code. **Change**: keep the purpose, do it differently. **New**: not in Catz Code. **Drop**: not in this app.
- **When**: **1** = first version for daily use. **1w** = first version, but built with the window, after the engine. **2** = later.
- To correct a line, name its number: "C7 in 2".

## Taken from Claude's recommendation, not confirmed by the user yet
- The name Loafinity.
- The app runs agents that already exist; our own agent is possible later (A17).
- What happens on Quit and after a PC restart (K7, J1, A2), messages during a turn (C7), history kept until deleted (A6).
- Chat names (C12), tokens before cost (B19), Git with the window (F1, F7), the Fable check later (G3).
- The engine is done when Claude and Grok work. The user first said Claude and Codex, but has no access to Codex.

## Not decided yet: questions about the look
Asked when the engine is done. Until then the lines below show the suggestion.

| No. | Suggestion |
|---|---|
| D9 | Drop the board's map view |
| B7 | Drop "group by status" in the sidebar |
| I6 | Drop the Water tab |
| E7 | Fold the Activity and Plan views into Chat |

## A. Agents and the engine
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| A1 | Runs chats with Claude Code only | Change | 1 | Any agent, through plug-ins. Claude Code and Grok Build are the first two |
| A2 | Chats run in small host programs and survive restarts, updates and crashes of the app | Keep | 1 | The most important promise of the app. After a PC restart chats show as stopped and go on when the user says so |
| A3 | Nothing said is lost or sent twice when the app was away | Keep | 1 | |
| A4 | Shows sessions started in a normal terminal or in the background | Change | 2 | Each agent needs its own way to find them |
| A5 | "Continue here": take over a terminal or background session | Keep | 2 | Where the agent can resume a session |
| A6 | Reads Claude's transcript files for everything it shows | Change | 1 | The engine keeps its own history, with command output, until the user deletes it |
| A7 | About 20 JSON files for settings and state | Change | 1 | One database |
| A8 | Model list asked from Claude Code, plus your own model names | Change | 1 | Asked from each agent |
| A9 | One memory cap and lower priority for all chats together | Keep | 1 | |
| A10 | Choose MCP servers per project: Auto, On, Off | Change | 2 | Agents set these up differently |
| A11 | Warns when one of its own threads hangs | Keep | 2 | |
| A12 | New: the screens hide what an agent can't do | New | 1 | For example no limit meter for an agent that has no plan limits |
| A13 | New: bring over projects, chats and token history from Catz Code | New | 2 | Needed before switching over |
| A14 | New: the user adds an agent with its name and start command | New | 1 | Any agent that speaks ACP. Can offer the public ACP list (46 agents) to pick from |
| A15 | New: each agent is asked what it can do | New | 1 | Resume, message during a turn, limits, token use. The app never guesses |
| A16 | New: an agent without any such connection, shown in a terminal | New | 2 | No approval buttons or token counts |
| A17 | New: our own agent that talks straight to a model | New | 2 | Possible later, as one more plug-in |

## B. Sidebar and home
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| B1 | Tree: project, chat | Change | 1 | Without areas, see B10 |
| B2 | "Your turn" lines on top, with Allow, Answer, Reply and Open | Keep | 1 | The reason the app exists |
| B3 | States: your turn, working, waiting, done, stopped, closed | Change | 1 | Your choice of 2026-12-30: each state has its own colour, shape and movement. Amber stays for "your turn" only |
| B4 | Each chat ends its turn with a hidden line saying what it needs | Change | 1 | Same idea, told to each agent in its own way |
| B5 | A small AI call reads the end of a turn when that line is missing | Change | 2 | Same, with a model you pick |
| B6 | Green dot on finished chats you haven't looked at | Keep | 1 | |
| B7 | Group by status instead of by project | Drop |  | Not decided yet |
| B8 | Filters: all, needs me, working; hide closed; one project only | Keep | 1 | |
| B9 | Name search, and full-text search in every chat | Keep | 1 | Text search gets simpler with one database |
| B10 | Areas, up to five levels deep | Drop | | Your choice of 2026-12-30: hardly used in Catz Code. The engine can still do it, the window doesn't show it |
| B11 | Chats filed into areas by matching words, or by a small AI call | Drop | | Goes with B10 |
| B12 | Projects without chats folded at the bottom, last used first | Keep | 1 | |
| B13 | Order projects by dragging; rename; remove from the list | Keep | 1 | |
| B14 | Text size and width of the sidebar | Keep | 1 | Text size for the whole app, not only the sidebar |
| B15 | Condense: fold each area's chats into one line | Drop | | Goes with B10 |
| B16 | Home page: working now, pick up, ready to start, not on GitHub | Keep | 2 | |
| B17 | Add a project; can also write starting files for it | Change | 1 | Adding is in 1. Starting files later, for each agent (`CLAUDE.md`, `AGENTS.md`) |
| B18 | Pause all chats | Keep | 1 | |
| B19 | One number beside each chat: cost or tokens | Change | 1 | Tokens first; cost with the window, because it needs price lists for each company |
| B21 | A working chat's line says "writing", "testing", "building 41%", "2nd in line" | Keep | 2 | Build progress comes from this PC's own build queue, so it must be optional |
| B20 | New: a small mark showing which agent runs the chat | New | 1 | |

## C. Chats
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| C1 | Start, continue, stop, close, reopen and delete chats | Keep | 1 | |
| C2 | New chat opens empty: project, model, permissions, effort | Change | 1 | Plus the agent |
| C3 | Text appears while it is written | Keep | 1 | |
| C4 | Permission cards: allow, always, deny with a reason; question cards | Keep | 1 | Buttons follow what the agent offers |
| C5 | Permission modes: auto, edits ok, ask first, plan only | Change | 1 | The same four words, matched to each agent's own settings |
| C6 | Change model, effort, permissions or folders in a running chat | Keep | 1 | |
| C7 | Message to a working chat goes in at once, plus a quick side reply | Change | 1 | Goes in at once where the agent allows it, else it waits for the end of the turn. Quick side replies: 2 |
| C8 | Queue a message for after the turn; the queue survives a restart | Keep | 1 | |
| C9 | Attach images, files and folders by drop, paste or picker | Keep | 1 | |
| C10 | Extra folders for a chat | Keep | 1 | |
| C11 | Tool steps folded into one line; a "files changed" line | Keep | 1 | |
| C12 | Chat names made by a small AI call; a name you type wins | Change | 1 | The first message, or a name you type, which wins. Names made by an AI call: 2, they cost tokens |
| C13 | Compact button for long chats | Keep | 2 | Where the agent has it |
| C14 | Saved prompts, for all projects or one | Keep | 2 | |
| C15 | Linked chats that message each other, with a budget | Keep | 2 | Could link chats of different agents |
| C16 | Slash command suggestions | Change | 2 | From each agent's own list |
| C17 | Subagents shown as running or finished | Keep | 2 | Where the agent has them |
| C18 | Push and merge entries that ask the chat to do the git work | Keep | 2 | |
| C19 | A recap of one or two sentences on a finished turn | Keep | 2 | Part of the helpers, H1 |
| C20 | Open a chat in a terminal or on claude.ai | Change | 2 | Terminal for each agent; claude.ai for Claude only |
| C21 | New: hand a chat over to another agent with a summary | New | 2 | An agent can't resume another agent's session, so it starts fresh from the summary |

## D. Dev board
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| D1 | The board is `BOARD.md` in the project folder | Keep | 2 | Readable by you and any agent; today's boards keep working |
| D2 | Features, stages, steps, `Needs`, `Files`, `Effort`, `Not-before`, `Area` | Keep | 2 | |
| D3 | `Agent:` line on a step | Change | 2 | Means a Claude Code agent file today. A new line is needed for which agent runs the step, plus the model |
| D4 | Four folding columns: Done, Working, Next up, Future | Keep | 2 | |
| D5 | Runs by itself: starts every step that can start | Keep | 2 | |
| D6 | Runs each step's check, sends failures back, tries harder, then pauses | Change | 2 | "Harder" is a ladder per agent, and can end at another agent |
| D7 | Shared checks, clean copy, whose fault a failure is | Keep | 2 | |
| D8 | Reviewer that decides whether a step is done | Change | 2 | Can be another agent than the one that did the work |
| D9 | Map view of the board | Drop |  | Not decided yet |
| D10 | Steps in their own git worktree, merged after the check | Keep | 2 | |
| D11 | Continues chats after a plan limit resets | Change | 2 | Or moves the step to an agent that has room, if you allow it |
| D12 | Holds back when Windows is low on memory | Keep | 2 | |
| D13 | Context cap that tells long step chats to wrap up | Keep | 2 | Size per model |
| D14 | Steps that wait for your word, "Needs your OK" | Change | 2 | The step says what the question is, with buttons to answer |
| D15 | Plan box that writes steps; Regroup; clear finished steps | Keep | 2 | |
| D16 | Drag cards between columns | Keep | 2 | |
| D17 | The board follows the chat you open | Keep | 2 | |
| D18 | A summary when a stage is finished | Keep | 2 | Part of the helpers, H1 |

## E. Code, console and terminals
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| E1 | Code tab: the files the chat edited, with what changed | Keep | 1 | |
| E9 | Code editor in that tab: whole file, colours, find, undo, save | Keep | 2 | Built on 2026-12-24 at your request, on egui, so its code may be worth reusing |
| E10 | The project's file tree beside the edited files | Keep | 2 | Goes with E9 |
| E11 | A file that both you and the chat changed: neither is overwritten | Keep | 2 | Goes with E9 |
| E2 | Code streams in while it is written; Follow goes from file to file with the agent | Keep | 2 | Only as live as the agent's own output |
| E3 | Console tab: the chat's commands and their output | Keep | 1 | |
| E4 | Knows which chat changed which file | Keep | 2 | The Git pane and the board depend on it |
| E5 | Real terminals that survive restarts | Keep | 2 | |
| E6 | Copy, scrollback, mouse and full-screen programs in terminals | Keep | 2 | |
| E7 | Activity and Plan views of a chat | Change | 2 | No longer in the tab row today. Not decided yet |
| E8 | A chat whose commands run in a terminal you can watch and type in | Keep | 2 | Each agent needs its own way to do it |

## F. Git
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| F1 | A line per project: changed, to push, to pull | Keep | 1w |  |
| F2 | Quiet fetch every 5 minutes | Keep | 2 | |
| F3 | Git pane: files grouped by chat, tick, commit, diff | Keep | 2 | |
| F4 | Push, pull, merge with a preview, switch and create branches, undo the last commit | Keep | 2 | Never forced |
| F5 | History | Keep | 2 | |
| F6 | Commit message drafted from the diff | Keep | 2 | Part of the helpers, H1 |
| F7 | Asks once before running git in a folder | Keep | 1w | Safety: a repository can name programs that git runs |

## G. Limits and usage
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| G1 | Meters for the 5-hour, weekly and per-model limits | Change | 1 | Per agent. I'd show only agents you use, the fullest first |
| G2 | Limits read through a status-line script | Change | 1 | From the chats themselves where possible, so there is nothing to set up |
| G3 | A tiny Fable request now and then to read its limit | Change | 2 | Until then only what a Fable chat reports by itself |
| G4 | Forecast: "full in 1 to 1.5 h" | Keep | 2 | |
| G5 | Usage page: hour to 12 months, by project and model | Change | 2 | Also by agent |
| G6 | Token history kept after Claude deletes its transcripts | Keep | 1 | Comes with the engine's own history |

## H. Helpers and money
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| H1 | Helpers on an Anthropic API key: reviewer, triage of failed checks, recap, second look at a "done", filing, summaries, drafts | Change | 2 | Any agent or key, picked per helper |
| H2 | Monthly spending cap, reserved before each call | Keep | 2 | One cap over all keys |
| H3 | Chats on API credit instead of the plan | Change | 2 | For each agent that allows it |
| H4 | Keys never shown, logged or sent to the phone | Keep | 1 | I'd store them with the system's own key store instead of a plain file: Windows' encryption, Mac's Keychain, Linux' Secret Service |

## I. Window and look
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| I1 | Panes: split, tabs, resize, drag, pop out into a window | Change | 1 | Split, tabs and resize in 1; pop-out in 2 |
| I2 | Plain black, amber only for "your turn", one main button colour | Change | 1 | Your choice of 2026-12-30: very dark grey, solid white text. Good for now, see `docs/look/README.md` |
| I3 | Seven dark themes | Keep | 2 | Easy once every colour comes from the design kit |
| I4 | Settings window | Keep | 1 | Plus a page per agent |
| I5 | Keyboard: next and previous chat, new chat, search | Change | 1 | More of it, with one list of all shortcuts |
| I6 | Water tab | Drop |  | Not decided yet |
| I7 | Public mode: made-up projects while you share your screen | Keep | 2 | |
| I8 | Soft chime when a chat needs you or finishes; no popups | Keep | 1 | Your choice of 2026-11-19 |
| I9 | New: a design kit and a gallery screen of every part | New | 1 | Built before the first real screen |

## J. Phone
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| J1 | Web page on the home network or Tailscale, paired by QR code | Keep | 2 | Works while the engine runs, also with the window closed |
| J2 | Home, chats, board and usage; answer, approve, send, start chats | Keep | 2 | |
| J3 | Send photos and files | Keep | 2 | |
| J4 | Alerts through ntfy, without names unless you allow it | Keep | 2 | |
| J5 | Only home network and Tailscale, secret token, size limits, off switch | Keep | 2 | Every guard stays |
| J6 | Asks for news every 2.5 seconds | Change | 2 | The engine sends changes as they happen |

## K. Running and updating
| No. | Today | New app | When | Note |
|---|---|---|---|---|
| K1 | Tray icon, start with Windows, one copy at a time | Keep | 1 | On Mac the menu bar and login items. Some Linux desktops show no tray, so nothing may be reachable only there |
| K2 | A new build is picked up on restart; a bad one is rolled back | Keep | 2 | |
| K3 | Starts again by itself after a crash | Keep | 2 | |
| K4 | Screenshots and self-tests without a window or tokens | Keep | 1 | How the look gets checked while building |
| K5 | Old "ClaudeDashboard" names inside Windows | Drop | | New names, so the old and new app can run side by side |
| K6 | Windows only | Change | 1 | Windows, Mac and Linux (your choice of 2026-12-27). Windows is built first, then the engine on the other two |
| K7 | New: closing the window changes nothing. "Quit" ends the app and phone access, running chats go on. "Quit and stop all chats" ends them too | New | 1 | |

## What the first version adds up to
Chats with Claude, Grok and any other ACP agent that survive restarts, the sidebar with "Your turn", approvals, the Code and
Console tabs, search, limits and split panes. No board, Git pane, terminals, editor or phone yet, so both apps are in use for a while.
They must not run the same chat at once: a chat belongs to the app that started it until A13 brings it over.

## When the engine is done
Claude and Grok chats both, and through the same commands:
- start, stream, ask for approval, stop and resume
- keep running when the test program closes, and lose or repeat nothing after the engine restarts or crashes
- are saved in the app's own history, can be searched, and show token use, and limits where the agent reports them

The proof of "any agent": a second real ACP agent, for example OpenCode with a local model, does the same after being added with
only a name and a start command. The fake agent can't prove that, because we write it ourselves.

## Rules to carry over
These were learned the hard way and hold for any design.
1. Never stop a chat, whatever happens to the app.
2. One picture of the state; the window and the phone only draw it.
3. The window never waits for a file, git or a lock.
4. "Couldn't read" is not "empty": never write over something that couldn't be read.
5. A wrong guess may cost you a look, never hide a question.
6. Never force: no forced push, no forced delete.
7. Skip work that didn't change instead of looking less often.
8. Nothing the app or its tests do comes in front of your window.

## Still to find out
- Seeing live what `docs/agents.md` has only from docs and source, Grok Build first.
- What bugs the user most about Catz Code.
