# devmon

A macOS menu bar app that shows how much memory your projects and AI coding sessions (Claude Code, Codex, OpenCode) take, grouped by project instead of by process.

## Features

- Groups processes by project: the nearest git repository, or the nearest folder with a manifest. Git worktrees count as part of their main repository.
- Shows AI sessions separately, together with everything they started: MCP servers, dev servers, shells.
- Finds forgotten processes whose parent has exited, and marks the menu bar icon with an orange dot.
- Stops a project's dev servers: gently first (SIGTERM), then offers to force quit those that ignore it.
- Counts compressed memory too, so idle processes don't look empty.
- Lives in the menu bar and can open at login.
- Interface in English, Russian, Spanish, German, French and Portuguese. It follows the system language; to change it, click the language code in the top right corner of the menu bar popover.

## Install

Requires macOS 11+ on Apple Silicon and [Rust](https://rustup.rs).

```sh
git clone https://github.com/VSmirnov17/devmon.git
cd devmon
./bundle.sh --install   # builds devmon.app and copies it to /Applications
```

`./bundle.sh` without the flag only builds `target/devmon.app`.

The app is signed ad hoc, without a developer certificate. If you copy a built `.app` to another Mac, allow it on first launch in System Settings → Privacy & Security, or run:

```sh
xattr -dr com.apple.quarantine /Applications/devmon.app
```

Building from source on the target Mac avoids this step.

## Command line

```sh
devmon                     # print a memory report (when run from a build, not from the .app)
devmon ui                  # open the window and the menu bar icon
devmon ui --hidden         # menu bar icon only
devmon stop <project>      # stop the project's dev servers, asks first
devmon autostart on|off    # open devmon.app at login
```

The command line output is always in English.

## Development

```sh
cargo run -- ui
cargo test
```

The UI is built with [Slint](https://slint.dev) and lives in `ui/`. The logic is in `src/`: `scan.rs` collects and groups processes, `stop.rs` stops them, `ui.rs` connects the data to the windows, and `i18n.rs` holds the translations. To add a language, add a table to `i18n.rs` and list it in `LANGS`.
