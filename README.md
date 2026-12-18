# rcc

Review AWS CodeCommit pull requests in your terminal.

rcc uses a mutt-style screen stack (repositories → pull requests → PR overview → diff
pager) with less/vim keys, syntax-highlighted diffs and inline comment threads.

![The diff pager: syntax-highlighted changes, changed words marked, and an inline review thread](docs/screenshots/diff.png)

## Screenshots

**Pull requests** in a repository, filterable by status and author:

![The pull request list](docs/screenshots/prs.png)

**The PR overview**: description, approval rules, merge check, files, commits and
discussion. Approve, merge or close from here.

![The PR overview](docs/screenshots/overview.png)

**Side by side** (`s`, on terminals 120 columns or wider):

![The side-by-side diff](docs/screenshots/split.png)

The screenshots use made-up data; `scripts/screenshots.py` regenerates them.


## Install

Download a prebuilt binary into `~/bin` (Linux binaries are static, so they run on any
distribution):

```sh
# Linux x86_64; for others use aarch64-unknown-linux-musl, aarch64-apple-darwin
# (Apple silicon) or x86_64-apple-darwin (Intel Mac)
target=x86_64-unknown-linux-musl
curl -fsSL https://github.com/aastaneh/rcc/releases/latest/download/rcc-$target.tar.gz \
  | tar xz -C ~/bin --strip-components=1 rcc-$target/rcc
```

Each archive has a `.sha256` file next to it on the
[releases page](https://github.com/aastaneh/rcc/releases). Or build from source with
`cargo install --git https://github.com/aastaneh/rcc`.

## Usage

```sh
rcc                       # choose a repository
rcc my-repo               # go straight to its pull requests
rcc my-repo 42            # go straight to PR 42
rcc --profile dev --region eu-west-1
rcc -U 10                 # show 10 unchanged lines around each change
rcc --theme InspiredGitHub    # see --list-themes
rcc --completions zsh > ~/.zfunc/_rcc
```

rcc uses the normal AWS credential chain (environment, `~/.aws/config`, SSO and so on).
Set `NO_COLOR` to turn colors off.

## Keys

Press `?` on any screen for its keys. The basics:

| Key | Action |
|---|---|
| `j` `k` / arrows | move |
| `Space` `b` / `PgDn` `PgUp` | page |
| `g` `G` / `Home` `End` | top / bottom |
| `Enter` / `→` | open |
| `q` / `Esc` / `←` | back |
| `l` | limit PRs: `status:merged author:ada words…` |
| `o` | sort PRs |
| `]c` `[c` | next / previous change |
| `]f` `[f` | next / previous file |
| `Tab` | mark file viewed, go to the next unviewed one |
| `v` | toggle viewed |
| `z` | full file ↔ changes with context |
| `o` / `Enter` | fold or unfold a comment thread, show hidden lines |
| `/` `n` `N` | search |
| `$` | reload |
| `c` | comment on the diff line (in the overview: on the PR) |
| `C` | comment on the PR |
| `r` `e` `d` | reply to / edit / delete the comment under the cursor |
| `+` | react (then `1`–`8`) |
| `a` `A` | approve / revoke |
| `M` | merge (`1` fast-forward, `2` squash, `3` three-way) |
| `X` | close without merging |
| `t` | activity timeline |
| `s` | side by side ↔ unified (needs 120 columns) |
| `\|` | pipe the diff to a command: `\| delta`, `\| vim -R -`, `\| wl-copy` |
| `!` | shell, with `RCC_REPO`, `RCC_PR`, `RCC_SOURCE_COMMIT`, `RCC_DEST_COMMIT`, `RCC_MERGE_BASE` and the branch names set |


Comments are written in `$VISUAL` or `$EDITOR` (falling back to `vi`). Write above the
`>8` scissors line; everything below it is context and is ignored. Save an empty message
to cancel. Squash and three-way merges open the editor too, for the merge commit message.

Viewed marks are saved in `~/.local/state/rcc/viewed.json` and clear themselves when a
file changes.

## Configuration

Defaults go in `~/.config/rcc/config.toml`; command-line flags override them.
`rcc --print-config` prints this example:

```toml
# profile = "default"
# region = "us-east-1"
# context = 3              # unchanged lines around each change
# theme = "base16-ocean.dark"   # see rcc --list-themes
# highlight = true         # syntax highlighting
# split = false            # start the pager side by side
# wait_after_pipe = true   # after |, wait for Enter before returning
```

## IAM permissions

Reading needs `codecommit:ListRepositories`, `ListPullRequests`, `GetPullRequest`,
`GetDifferences`, `GetBlob`, `GetCommentsForPullRequest`,
`GetPullRequestApprovalStates` and `EvaluatePullRequestApprovalRules`.

Commenting also needs `PostCommentForPullRequest`, `PostCommentReply`, `UpdateComment`,
`DeleteCommentContent` and `PutCommentReaction`.

The commit list and timeline need `GetCommit` and `DescribePullRequestEvents`; the merge
check needs `GetMergeConflicts`. Acting on PRs needs `UpdatePullRequestApprovalState`,
`MergePullRequestByFastForward`, `MergePullRequestBySquash`,
`MergePullRequestByThreeWay` and `UpdatePullRequestStatus`.

## Building

```sh
cargo build --release     # binary at target/release/rcc
cargo test
```

Releases: push a `v*` tag; `.github/workflows/release.yml` builds every target and
publishes the archives.

See [docs/PLAN.md](docs/PLAN.md) for the roadmap.

## License

MIT; see [LICENSE](LICENSE).
