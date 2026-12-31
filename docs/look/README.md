# The look of the window

`mockup.html` is the drawing to build from: open it in a browser and click through it. The user approved it on 2026-12-30 **for now**: the whole look
will be changed one day. So nothing outside `crates/look` and `crates/window` may know a colour, a size or where something stands.
`mockup.html#1` to `#12` opens a situation (without a window: headless Chrome with `--screenshot`), `#test` runs its own clicks. The strip along the top,
with the background switch, is not part of the app. "Dark" is the chosen background. The agents' answers in it are made up.

## Rules
- Chats on the left with "Your turn" on top, the open chat on the right. No areas (sub-categories).
- Background `#0d0d0d`, all real text solid `#f5f5f5`; grey `#949494` only for side information (project, time, tabs that aren't open).
  The other colours are the variables under `:root` in the mockup.
- Every state has its own colour, shape and movement, and is also written as a word: colour is never the only sign.
  - your turn: amber dot that pulses. Amber is used for nothing else.
  - working: blue ring that spins. Waiting for something that isn't the user: purple dotted ring that turns slowly.
  - done: green tick, dim once the user looked at it. Stopped: red square. Closed: hidden until asked for.
- Movement tells something and is short (under 0.4 s, except the state marks): a new message slides in, a line of the list glides to its new place, text comes in as
  it is written. None of it when the system asks for less movement, and nothing is drawn again while nothing moves.
- Simple and compact. No neon, no clutter, no popups.

## What it costs
Measured on 2026-12-31 with a release build, 200 old chats, 16 processors, on a desktop that nobody sees (`what_it_costs` in `crates/window/tests/program.rs`
says how to do it again):
- The first picture: half a second after the start, with or without an engine that runs already; 1.6 s while other builds kept all processors busy.
- At rest: 0.0000 of one processor in 10 s, its engine too. Ten chats that write 20 times a second, one of them open: 0.15 of one processor, its engine 0.02.
- Memory of its own: 190 to 205 MB, also with ten chats at work. Its engine: 3 to 5 MB. Agents and keepers not counted.
