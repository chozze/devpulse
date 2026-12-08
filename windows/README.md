# DevPulse for Windows

A Windows port of [DevPulse](https://github.com/jiripisa/devpulse) (MIT, © Jiří Píša), the macOS
menu bar app: your GitHub PRs, review requests, Jira tickets and running Claude Code sessions in
the Windows tray.

## Use

- **Left-click the tray icon** (or press **Ctrl+Alt+D**) to open the list; click a row to open the
  PR or ticket in the browser. A Claude Code row brings Windows Terminal to the front.
- Each PR shows whether its branch has the latest base branch (`Up to date with main`, `3 commits
  behind main`, or `Conflicts with main — resolve them locally`). On your own PRs: **Rebase**
  (GitHub's “Update branch › Rebase”), and once the PR is approved and up to date, **Rebase &
  merge** (asks to confirm with a second click, and warns when CI is not green).
- **Keep open**: the pin in the window's header (or Settings › General) keeps it open and on top
  until you close it with × or Esc; drag it by its header, it reopens where you left it.
- A PR with changes requested shows for how long (`Changes requested · 7 d`). Once you asked
  everyone who requested changes to review again, it shows `Re-review requested · 2 h` instead.
- **Right-click** the icon: Refresh now, Settings…, Quit.
- The icon gets an amber dot while a Claude Code session waits for your input.
- Notifications: review requests, new comments, CI results, Claude waiting/finished (configurable).

## Setup

- **GitHub** uses your `gh` login, from Windows (`gh.exe`) or from WSL; or paste a personal access
  token in Settings › GitHub.
- **Which repositories**: Settings › GitHub › Tracked repositories: all of them, or only the ones
  you tick in the list loaded from GitHub (you can also type `owner/name`). PRs from other
  repositories are not shown and do not notify.
- **Jira**: Settings › Jira: site, e-mail and an API token (kept in Windows Credential Manager).
- **Order of tickets**: Settings › Jira › Board columns, `To Do, In Progress, In Review, Ready to QA`
  by default: tickets are listed by their status in that order, like the board; other statuses
  follow; the most recently updated first within a column.
- **Claude Code**: sessions are read from WSL (`~/.claude/sessions`) of the default distribution,
  or the one named in Settings › Claude Code.

Settings and state live in `%APPDATA%\DevPulse` (`settings.json`, `seen.json`, `devpulse.log`).

`DevPulse.exe --diagnose` checks every source once and prints the result.

## Build (from WSL)

Cross-compiled with the MSVC target, `rust-lld` and the Windows SDK unpacked by
[xwin](https://github.com/Jake-Shadle/xwin):

```sh
rustup target add x86_64-pc-windows-msvc
cargo install --locked xwin
xwin --accept-license --arch x86_64 splat --output ~/.xwin
./install.sh        # build, copy to %LOCALAPPDATA%\Programs\DevPulse, start
```

`build.rs` looks for the SDK in `~/.xwin` (or `$XWIN_DIR`) and embeds the app icon. The
binary is `target/x86_64-pc-windows-msvc/release/devpulse-windows.exe`. Unit tests build with
`cargo test --no-run`; run the test `.exe` on Windows (from WSL it can be started directly).

Not ported: the quick launcher (⌥Space), the `devpulse` terminal client, self-update, and
Ghostty tab focusing.
