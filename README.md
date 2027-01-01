<img src="docs/look/logo.png" width="128" alt="">

# Loafinity

One app for any AI coding agent, written in Rust.

**Early work: there is nothing to use yet.** The engine that runs the chats is being built first. There is no window so far. It is
tested on Windows, Mac and Linux.

## The idea

- An engine without a window runs the chats and keeps their history. The window and the phone will only show it.
- Each chat has a small program of its own that holds the agent, so a chat goes on when the app closes, crashes or is updated.
- Agents come in through plug-ins: one for Claude Code, and one for every agent that speaks the
  [Agent Client Protocol](https://agentclientprotocol.com).
- You sign in to your agents in their own programs. Loafinity never reads or stores a login.

More in [docs/design.md](docs/design.md) (how it works) and [docs/features.md](docs/features.md) (what is planned).

## Build and test

Needs Rust 1.89 or newer. On Debian and Ubuntu also `libasound2-dev` for the sound, and for the tests on a computer without a graphics
card `mesa-vulkan-drivers`. The window itself loads `libxkbcommon-x11-0`, `libxcursor1` and `libxi6`, which a desktop mostly has.

```
cargo build --workspace
cargo test --workspace
```

The tests use a fake agent and cost no tokens.

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you say otherwise, any contribution you submit for inclusion in this work, as defined in the Apache-2.0 license, is
dual licensed as above, without any additional terms or conditions.
