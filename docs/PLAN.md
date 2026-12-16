# rcc plan

rcc is a terminal UI for reviewing AWS CodeCommit pull requests, written in Rust with
ratatui. It follows the feature set of
[review-codecommit](https://github.com/watany-dev/review-codecommit), with a different UI.

## Principles

- **The mutt model.** A stack of full-screen views, one thing focused at a time. No
  permanent side panes.
- **Familiar keys.** mutt on list screens, less/vim in the pager, a hint line on every
  screen. The usual arrow, PgUp/PgDn and Home/End keys always work too. No Ctrl-heavy
  schemes, which clash with terminals, tmux and flow control.
- **Standard Linux tools where possible.** `$VISUAL`/`$EDITOR` for writing, `|` to pipe diffs
  to any command, `!` for a shell.

## Screens

1. **Repository index**: list of repos, `/` to filter. Skipped when a repo is given on
   the command line.
2. **PR index**: PR number, title, author, branch, age, status. `l` limits, `o` sorts, the
   list loads more as you scroll.
3. **PR overview** (like mutt's attachment menu): description, approval rules, files with
   viewed marks, general discussion, outdated inline comments. Choosing a file opens the
   pager at that file.
4. **Pager**: full-width diff of all files, with syntax highlighting, context folding and
   inline comment threads.

## Keys

| Key | Action |
|---|---|
| `j`/`k`, `↓`/`↑` | move |
| `Space`/`b`, `PgDn`/`PgUp`, `^f`/`^b` | page down / up |
| `^d`/`^u` | half page |
| `g`/`G`, `Home`/`End` | top / bottom |
| `Enter`/`→` | open |
| `q`/`Esc`/`←` | back (only `q` quits, from the repository list) |
| `$`/`^r` | reload |
| `?` | help for the current screen |
| `/` (repos) | filter |
| `l` (PRs) | limit: words match title/author, `status:open\|closed\|merged`, `author:NAME` |
| `o` (PRs) | cycle sort: updated, created, number, author |
| `Tab` (overview) | next unviewed file |
| `v` (overview, pager) | toggle file viewed |
| `]c`/`[c` | next / previous change |
| `]f`/`[f` | next / previous file |
| `Tab` (pager) | mark file viewed, go to next unviewed |
| `z` | full files ↔ context only (`-U N`, default 3) |
| `Enter` (pager) | show hidden lines / fold or unfold a thread |
| `o` (pager) | fold or unfold a comment thread |
| `/`, `n`/`N` | search, next / previous match |
| `c` (pager) | comment on the diff line under the cursor |
| `c` (overview), `C` | comment on the whole PR |
| `r` | reply to the comment under the cursor |
| `e` / `d` | edit / delete the comment under the cursor (y/N confirm) |
| `+` then `1`–`8` | react 👍 👎 😄 🎉 😕 ❤️ 🚀 👀 |

| `a` / `A` | approve / revoke (y/N confirm) |
| `M` | merge: `1` fast-forward, `2` squash, `3` three-way |
| `X` | close without merging (y/N confirm) |
| `t` (overview) | activity timeline |

| `s` (pager) | side by side ↔ unified |
| `\|` | pipe the diff (git patch format) to a command |
| `!` | shell with `RCC_REPO`, `RCC_PR`, `RCC_SOURCE_COMMIT`… set |

## Decisions

- Diffs compare the **merge base** with the source tip (like GitHub's three-dot diff), not
  the destination tip.
- Inline comments made on an older revision are listed as **outdated** in the overview,
  because their line numbers may no longer match.
- **Viewed marks persist** in `$XDG_STATE_HOME/rcc/viewed.json` (usually
  `~/.local/state/rcc/`), keyed by blob id. A mark clears itself when new commits change
  the file.
- `?` is help everywhere. Search backward with `/` and then `N`.
- Comments are written in `$VISUAL`, then `$EDITOR`, then `vi`, run through `sh -c` so
  the variable may include arguments. The file has your text above a git-style scissors
  line (`# --- >8 ---`) and context below it. Only the scissors line and what follows are
  dropped, so Markdown headings survive. An empty message cancels. If a post fails, the
  text is offered again the next time you write for the same target.
- Inline comments use the PR's destination commit as `beforeCommitId` (as the original
  tool does). A comment on a deleted line is anchored to the old file version, every
  other line to the new one.
- Terminal input is read on a thread that rcc pauses while the editor runs, so the
  editor never loses keystrokes.
- **Merging** checks for conflicts against the destination *branch* first (not the commit
  recorded on the PR, which may be stale). Fast-forward asks y/N. Squash and three-way
  open `$EDITOR` with the merge commit message (PR title and description): saving
  merges, an empty message cancels, as with `git merge`. The source commit is sent with
  the merge, so it fails if new commits were pushed in the meantime.
- Open PRs show a three-way merge check in the overview.
- **Commits** are found by following first parents from the source tip to the merge
  base (at most 100). Choosing one opens the pager on its diff against its first parent.
  Comments and viewed marks belong to the whole PR, so they're off in a commit's view.
- The **timeline** merges CodeCommit's PR events with the comments, oldest first, and
  opens at the newest entry.
- Myers diff from the `similar` crate, with a 2-second limit for pathological inputs.
- Files over 20,000 lines are shown without highlighting.

## Phases

1. **Read-only review** ✅: CLI, all four screens, unified diff, syntax highlighting,
   inline and general comments, folding, search, persisted viewed state, help.
2. **Commenting** ✅: new, inline, reply, edit, delete and react, all written in
   `$EDITOR` from a git-commit-style template.
3. **PR actions** ✅: approve/revoke, merge (fast-forward/squash/three-way, with a
   conflict check first), close, showing one commit at a time, activity timeline.
4. **Polish** ✅: split view (`s`, with automatic fallback on narrow terminals), `|` and `!`,
   highlighting of changed words within a line, config file
   (`~/.config/rcc/config.toml`).
   - Side by side needs 120 columns; narrower, the pager stays unified and says why.
     Removed and added lines in a change block pair up in order. `c` on a pair comments
     on the right (new) side; comment on a removed line from the unified view.
   - Word marks only appear on paired lines with at least half their text in common.
   - `|` sends a `git diff`-style patch (tabs and missing final newlines intact, so
     `git apply` takes it), then waits for Enter like mutt (`wait_after_pipe = false`
     to skip).
5. **Release**: GitHub repo, CI (fmt, clippy, tests), release binaries for
   linux-musl x86_64/aarch64 and macOS (Apple silicon and Intel). A plain Actions
   workflow instead of cargo-dist: four native builds (GitHub's ARM runners build
   aarch64 Linux natively) and `gh release create`, with nothing generated to keep in
   sync. Install with
   `curl -fsSL …/releases/latest/download/rcc-x86_64-unknown-linux-musl.tar.gz | tar xz …`.

## Later

- `rcc create`: open a PR from the current git branch, with title and description written
  in `$EDITOR`.
- Auto-refresh, and marking PRs updated since you last looked (like mutt's `N` flag).
