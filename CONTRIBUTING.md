# Contributing to Graveyard

The product is deliberately small: a sidebar for the coding agents you
coordinate, sessions that outlive their panes, and exact resume. A change
should make one of those more reliable or more legible. A new button, flag,
alias or setting needs a reason.

## Local checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --test tests/bridges.mjs
sh scripts/package.sh
```

Node is used only for the OpenCode bridge tests and the README animation. The
Graveyard executable has no runtime dependency. Keep `Cargo.lock` current. CI
rejects a release executable over 10 MiB.

## The README animation

`docs/assets/demo.gif` is generated, not recorded:

```sh
node scripts/demo/record.mjs
```

`scripts/demo/frames.rs` plays a scripted session through the real sidebar
renderer and state machine, `render.html` draws each frame as a terminal
window, and ffmpeg assembles them. Run it again when the sidebar changes. It
needs Google Chrome and ffmpeg, and uses JetBrains Mono when it is installed.

`node scripts/demo/record.mjs card` writes `docs/assets/social.png`, the
repository's social preview image, from the same session. Upload it again in
the repository settings after regenerating it.

## Tests

- Use a temporary state directory and a temporary home. `tests/common` has a
  sandbox that stops its sessions when it is dropped.
- Never run a real agent. The stand-in agent in `tests/common` calls the real
  hook command and is built by the test.
- Never talk to a real terminal. Effects are tested against a recording
  implementation of `Terminals`.
- Never install hooks into the contributor's account, type into existing
  terminals, or signal a process the test did not start.
- Spawn the binary through `common::cli`, which clears ambient `GRAVEYARD_*`
  variables, so the suite passes inside a Graveyard coordinator.
- A change to how Graveyard talks to acpee is also run against the real one:
  `cargo test --test real_acpee -- --ignored --test-threads=1`. It needs acpee
  0.3.0 or newer and `python3`, starts real subagents with a stand-in harness
  in a temporary repository, and is ignored by default. When acpee's output
  changes, replace the reports in `tests/data/acpee` with what it prints.

## Where things go

- Decisions belong in pure functions: `lifecycle`, `watch::judge`,
  `ui::state`, `ui::model::classify`, `agents`. Test them there.
- Terminal effects go behind `terminal::Terminals`. Nothing else names a
  terminal application.
- Process inspection lives in `native`, agent protocols in `capture`,
  session hosting in `runtime::pty`.
- A phase change is one guarded statement: state the phase and owner you
  observed. Do not add an unconditional update.
- A step that fails is reported with its reason. Do not discard a `Result`
  unless the comment beside it says why the outcome cannot matter.

## Releases

Add a section for the version to `CHANGELOG.md` before tagging. CI publishes it
as the release notes and refuses a tag that has none. Keep it short: what was
fixed, what is new, in plain sentences.

## What a useful change includes

- A clear trigger and the expected outcome.
- A regression test for a fixed failure, especially for identity, concurrency
  or anything that closes, kills or deletes.
- Honest notes in `docs/verification.md` when a change needs a real Ghostty
  window or a real agent to confirm.

The correctness rule: resume the exact conversation, or leave it alone and say
why.
