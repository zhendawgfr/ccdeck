# ccdeck

Keyboard-driven terminal cockpit for Claude Code, in the spirit of Omarchy.

```
╭ spaces ──────────╮╭ claude ⠹ fix flaky e2e tests ─────────╮╭ info ───────────────────╮
│ 1 myproject 2    ││                                        ││ SESSION                 │
│ ▌⠹ fix flaky e2e ││   (the real `claude` TUI, embedded)    ││  status  ⠹ working·Bash │
│  ✓ refactor      ││                                        ││  model   Opus · high    │
│ 2 backend        ││                                        ││  context ▰▰▰▰▱▱▱▱ 41%    │
│  ? api-fix  Bash │╰────────────────────────────────────────╯│  cost    $1.82 +120 -30 │
│                  │╭ shell ~/src/myproject  follow ● ───────╮│ GIT                     │
│                  ││ $ _                                    ││  ⎇ fix/flaky-ci ↑2      │
│                  ││                                        ││ MCP (m: health)         │
╰──────────────────╯╰────────────────────────────────────────╯╰─────────────────────────╯
 ◆ ccdeck  1 myproject  fix flaky e2e tests          ^Space leader · Alt+1-9 space · …
```

* **Left:** spaces (project folders) and their Claude sessions, with status:
  `⠹` working, `?` needs permission, `◉` waiting for you, `✓` done, `○` idle, `✗` exited,
  `◇` saved from the last run (resumes when you open it).
* **Center:** the real Claude Code TUI running in an embedded terminal emulator
  ([alacritty_terminal](https://crates.io/crates/alacritty_terminal), the emulator used by Alacritty and Zed).
* **Bottom:** a shell for that session. It **follows Claude's working directory**: when Claude
  `cd`s or moves into a worktree, the shell follows.
* **Right:** model, context %, cost, 5h/7d plan limits, git branch/changes/PR/worktrees, MCP servers.

## Themes

Tokyo Night (default), Catppuccin Mocha / Latte, Gruvbox Dark, Nord, Rosé Pine, Kanagawa,
Everforest, Monokai Pro, Dracula, and **Terminal** (keeps your terminal's own colors).
The choice is saved in `~/.config/ccdeck/theme`.

A theme colors ccdeck and the embedded terminals: their default text and background, and the
16 ANSI colors your shell prompt and `ls` use. Claude Code draws its own UI in its own colors; with
a light theme, pick a light theme in Claude too (`/theme`), or an "ANSI colors only" one so it
follows ccdeck's palette.

Every pane is a card with its own background, a colored label and an accent border when focused:
`✻ CLAUDE` (warm accent, brightest background), `❯ SHELL` (green accent, darker console
background), `◆ SPACES`, `◆ INFO`.

## Install

macOS (Apple Silicon or Intel) or Linux:

```sh
# Homebrew
brew install zhendawgfr/tap/ccdeck

# or the install script (puts ccdeck in ~/.cargo/bin)
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/zhendawgfr/ccdeck/releases/latest/download/ccdeck-installer.sh | sh

# or from source (needs Rust)
cargo install --git https://github.com/zhendawgfr/ccdeck --locked
```

ccdeck is developed and tested on macOS. The Linux builds compile but are untested. Windows is not
supported.

### Requirements

* [Claude Code](https://docs.claude.com/en/docs/claude-code) as `claude` on your `PATH`. Use a
  recent version: the shell follows Claude through the `CwdChanged` hook (tested with 2.1.335).
* `git`.
* Optional: `zsh` or `fish` (only these shells follow Claude's directory), [`gh`](https://cli.github.com)
  (pull request in the info panel), [`hunk`](https://hunk.dev/) (diff view;
  without it, `git diff` in `less`).
* A terminal that passes `Cmd` and `Alt` keys through. See [Terminal setup](#terminal-setup-macos).

## Usage

```sh
ccdeck ~/src/myproject ~/src/backend
```

ccdeck reopens the spaces and sessions you had last time (see below). Directories given as
arguments are added as spaces. On the very first run, spaces come from `~/.config/ccdeck/spaces`
(one path per line), else the current directory.

### Restoring sessions

When ccdeck quits, its spaces and sessions are kept in `~/.local/state/ccdeck/state.json`
(only folders and Claude session ids; Claude Code keeps the conversations). Next time:

* every space is back, with its sessions listed as `◇`;
* the session you had open starts right away with `claude --resume <id>`;
* the others start when you open them, so ten saved sessions don't start ten Claudes at once;
* a session that never got a prompt starts fresh under the same id.

A session whose Claude exited (`✗`) restarts the same way: focus it and press Enter.

## Keys

`Ctrl+Space` is the leader key (like tmux's prefix); you can pick another one with *Leader key…* in
the palette (see [Terminal setup](#terminal-setup-macos)). Claude Code already uses many `Alt+letter`
keys, so ccdeck binds only the leader plus a few `Alt` keys that Claude Code leaves free.

| Keys | Action |
|---|---|
| `Cmd+K` (or `Ctrl+Space p`) | **command palette**: every action with its shortcut, plus live sessions and spaces. Type to filter, Enter to run. `Cmd+K` needs a terminal with the kitty keyboard protocol (Ghostty, kitty, WezTerm); elsewhere, such as Terminal.app, ccdeck's tips show `Ctrl+Space p` |
| `Ctrl+Space` then `h j k l` / arrows | focus pane |
| `Ctrl+Space` then `.` `,` | next / previous session |
| `Ctrl+Space` then `1`–`9` | jump to space |
| `Ctrl+Space` then `n` / `w` | new session / new session in a git worktree (`claude -w`) |
| `Ctrl+Space` then `o` | new session in **another project**: recent Claude projects (fuzzy), or type `/` / `~` to browse any path (Tab completes). Adds it as a space |
| `Ctrl+Space` then `r` | resume a past session of this space |
| `Ctrl+Space` then `e` | rename session (kept across restarts and in the resume list; empty name = automatic) |
| `Ctrl+Space` then `x` | close session |
| `Ctrl+Space` then `s` `i` `b` `z` | toggle shell / info / sidebar, zoom |
| `Ctrl+Space` then `f` | shell follows Claude's directory: on/off |
| `Ctrl+Space` then `t` | theme picker (live preview; Enter keeps, Esc reverts) |
| `Ctrl+Space` then `m` | check MCP health (`claude mcp list`) |
| `Ctrl+Space` then `?` / `q` | help / quit |
| `Alt+1`–`9`, `Alt+,` `Alt+.`, `Alt+Shift+H/J/K/L` | direct: space, session, focus |
| `Ctrl+Space` then `d`, or click **± diff** (status bar, info panel) | **diff** of the directory Claude works in (its worktree too), shown over the Claude and shell panes. Uses `hunk diff` when hunk is installed, else `git diff` in `less`. `q` or `Ctrl+Space d` closes it |
| `Ctrl+Space` then `u` | **scroll mode** (Claude, or the focused shell): `j`/`k` or arrows by line, `J`/`K` by 5, `u`/`d` or PgUp/PgDn by half a page, `Esc` done |
| `Shift+PgUp/PgDn`, `Alt+PgUp/PgDn` | scroll half a page (in Claude too; on a Mac keyboard PgUp is `Fn+↑`) |
| `Shift+Enter` / `Alt+Enter` | newline in Claude's prompt |
| mouse wheel | scrolls the pane under the pointer (Claude's history, the shell's scrollback) |
| click | focuses a pane, opens a session or space in the sidebar, picks a row in a popup. **☰ menu** in the status bar opens the palette, so everything works with the mouse alone |
| drag in the shell | selects and copies to the clipboard (double-click: word, triple: line) |
| `Shift`+drag | your terminal's own selection, anywhere |

In the Claude pane, clicks and drags go to Claude Code itself (it selects and copies text on its own).

The resume list (`r`) is a filter like the palette: type part of a title, `↑↓` to move, Enter to resume.

### Terminal setup (macOS)

On a Mac, `Ctrl+Space` may switch the keyboard layout instead of reaching ccdeck: macOS binds it to
*Select the previous input source* by default. ccdeck checks for that at startup and says so in the
status bar. Either turn the shortcut off (System Settings → Keyboard → Keyboard Shortcuts → Input
Sources), or pick another leader key: click **☰ menu** → *Leader key…* and press the key you want,
for example `Ctrl+]`. It is saved in `~/.config/ccdeck/leader`, and every tip in ccdeck follows it.

**Terminal.app**: Settings → Profiles → Keyboard → check **Use Option as Meta key** (for `Alt+1`–`9`,
`Alt+,` `Alt+.`). Terminal.app never passes `Cmd+K` to programs, so open the palette with
`Ctrl+Space p`.

**Ghostty**: the terminal keeps `Cmd` keys for itself and turns `Option` into special characters,
so two lines of config are needed (`~/Library/Application Support/com.mitchellh.ghostty/config.ghostty`,
reload with `Cmd+Shift+,`):

```
macos-option-as-alt = left      # Alt+1..9, Alt+, Alt+. ...
keybind = cmd+k=unbind          # let Cmd+K reach ccdeck (Ghostty uses it for "clear screen")
```

Check what actually arrives (also through herdr/tmux) with `ccdeck keys`: Cmd+K must show
`Char('k')` with `SUPER`, and scrolling must print `mouse ScrollUp`/`ScrollDown` lines. No mouse
lines means the layer in between keeps the mouse for itself. If it doesn't, the layer in between drops the Cmd modifier; then send the
key explicitly instead of unbinding it:

```
keybind = cmd+k=text:\x1b[107;9u
```

(This sends that sequence to every program, so other shells will print junk on Cmd+K.)

## How it talks to Claude Code

ccdeck changes none of your config. Each session starts as

```
claude --session-id <uuid> --settings ~/.cache/ccdeck/settings.json
```

That settings file adds two things on top of your own settings:

* **Hooks** (`SessionStart`, `UserPromptSubmit`, `Pre/PostToolUse`, `PermissionRequest`,
  `Notification`, `Stop`, `SessionEnd`, `CwdChanged`) that run `ccdeck hook`. It appends one
  line per event to `~/.cache/ccdeck/sessions/<pane>.events.jsonl` and prints nothing.
* **Status line** `ccdeck statusline`. It saves the payload (model, cost, context, rate limits),
  then runs **your** status line command, so Claude's status line looks the same as before.

### The shell follows Claude's directory

1. Claude's `CwdChanged` hook (and every hook's `cwd`) tells ccdeck where Claude works. A
   `git worktree add <path>` run by Claude counts too, even when Claude never `cd`s into it.
2. ccdeck writes that path to `$CCDECK_CWD_FILE` and sends `SIGUSR1` to the shell, but only
   while the shell sits at its prompt. It never types into your command line.
3. A small shell integration `cd`s and redraws the prompt, without editing your dotfiles: zsh
   loads it through `ZDOTDIR`, fish through `fish -C`. A busy shell applies the change at its
   next prompt.
4. If you `cd` somewhere yourself, the shell stays there until Claude moves again.

Other shells (bash, nushell…) don't follow: their shell pane opens in Claude's current directory,
then stays where you leave it.

## Status

First draft. Known gaps:

* The emulator doesn't advertise the kitty keyboard protocol, so Claude Code receives legacy
  key sequences.
* `x` on an empty space in the sidebar removes it.
* Quitting stops every Claude; they resume on the next start, but there's no detach (a running
  task does not continue while ccdeck is closed).
* Two ccdeck windows open at once both write the state file; the one that quits last wins.
* Tested on macOS only; Linux builds are untested.

## Development

```sh
cargo build --release
./target/release/ccdeck
cargo test && cargo clippy
```

Releases are built by [dist](https://opensource.axo.dev/cargo-dist/) on GitHub Actions
(`.github/workflows/release.yml`): set `version` in `Cargo.toml`, commit, then push a matching tag:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

That builds the macOS and Linux binaries, creates the GitHub release with the install script,
and updates the Homebrew formula in `zhendawgfr/homebrew-tap`.

## License

[MIT](LICENSE)
