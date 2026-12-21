# Herdr fork workflow

This guide covers development and maintenance of `sktylr/herdr`. Use the
universal project rules in [AGENTS.md](AGENTS.md) when working on the code.
Keep fork-specific decisions here so upstream changes to its guidance can
merge cleanly.

## Branches and remotes

| Branch | Purpose |
| --- | --- |
| `master` | Fast-forward mirror of `upstream/master`. |
| `fork/main` | Integration branch containing the fork features we use together. |
| `feature/<name>` | One feature or fix, based on `fork/main`. Build it locally to try it in isolation from other in-progress changes. Merge into `fork/main` when we choose to adopt it. |
| `sync/<name>` | Short-lived branch off `fork/main` for reconciling and testing an upstream update. |

`origin` is the writable fork at `sktylr/herdr`. `upstream` fetches from
`herdrdev/herdr` and has pushes disabled. When reviewing a branch on GitHub,
use `sktylr/herdr:fork/main` as the pull request base.

In a new clone, configure the upstream remote before the first sync.

```sh
git remote add upstream https://github.com/herdrdev/herdr.git
git remote set-url --push upstream disabled://upstream
```

Keep fork setup and feature changes in separate commits so each can be reviewed
or reverted independently. Land each feature separately. For a fresh feature
branch, run `git switch -c feature/<name> fork/main`.

## Commits

Use lowercase conventional commit subjects. For this fork, credit agent
contributions with `Assisted-by` and `Co-Authored-By` trailers. Add
`Signed-off-by` only when explicitly requested.

```sh
git commit --trailer 'Assisted-by: Codex' \
  --trailer 'Co-Authored-By: codex <codex@openai.com>'
```

For Claude, use `Assisted-by: Claude` and
`Co-Authored-By: claude <noreply@anthropic.ai>`.

## Bring in upstream updates

Start the sync from a clean working tree. Check the upstream release notes when
syncing for a new version. Use a sync branch to review and merge the upstream
development history.

```sh
git fetch --tags upstream
git switch master
git merge --ff-only upstream/master
git switch -c "sync/upstream-$(git rev-parse --short master)" fork/main
git log --oneline HEAD..master
git merge master
make test
make lint
```

Once the update is ready, merge the sync branch into `fork/main`, preserving
the upstream merge history so future syncs can build on it. Use
`git push origin master fork/main` to publish the two branches to the fork.
Bring `fork/main` into any feature branch that needs the new base. To inspect
or build an exact upstream release on its own, check out its release tag in a
separate worktree.

## Sidebar icon font

On the machine running your terminal, run `make install-icons` to install
Symbols Nerd Font Mono 3.5.1. The target verifies the pinned archive before
installing the font. Set `FONT_DIR` to choose another destination.

Use the symbols font as a fallback if your terminal supports it. In Ghostty,
add this mapping to keep your current text font.

```ini
font-codepoint-map = U+EC1E,U+EC67,U+EC81-U+EC82=Symbols Nerd Font Mono
```

In macOS Terminal, choose a full Nerd Font Mono 3.5 or later in **Settings →
Profiles → Text → Font** if the symbols font alone does not provide fallback.

## Right sidebar and TODOs

Press the configured prefix followed by `t` (`Ctrl+B` by default, then `t`) to
open or close the right sidebar. Click the edge chevron to reopen it, or the
`×` in its header to close it. Opening the TODO tab focuses it; press `Esc` to
return typing to the terminal. Press `n` to open the **Add TODO** popup, type a
title, then press `Enter` to save or `Esc` to cancel. Use Up/Down to select.
Press `Enter` to toggle the selected item. Enter or a click on the Completed
header collapses or expands that section. Press `d` to remove the selected item.
TODOs live in `state_dir/todos.json`, are shared
across local client sessions, and expire seven days after completion.

## Build, test, and install

On macOS or Linux, use the toolchain pinned in
[rust-toolchain.toml](rust-toolchain.toml) and the Zig version in
[CI](.github/workflows/ci.yml). The test recipes also use `just`,
`cargo-nextest`, Python, Node.js, and Bun.

| Command | Result |
| --- | --- |
| `make build` | Build the release binary with the upstream `just build` recipe. |
| `make test` | Run the standard test suite via `just test`. |
| `make lint` | Check Rust formatting and run Clippy via `just lint`. |
| `make install` | Build the current checkout and install it at `~/.local/bin/herdr`. |

`make install PREFIX=/path/to/prefix` installs under that prefix's `bin`
directory. Put `~/.local/bin` before Homebrew's `bin` on your `PATH` and use
`command -v herdr` to confirm that the shell picks up the fork. Run `herdr`
from a fresh terminal to attach to the default session.

```sh
herdr
```

Run `make install` again after syncing or changing branches to pick up that
checkout's build. Restart the default server when you're ready to run the new
binary.

Builds from `make build` and `make install` check the upstream Herdr release
feed. When a newer version is available, follow [Bring in upstream
updates](#bring-in-upstream-updates), then run `make install` from the updated
fork checkout. The fork's `herdr update` command displays these instructions.
