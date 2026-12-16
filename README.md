# rcc

Review AWS CodeCommit pull requests in your terminal.

rcc uses a mutt-style screen stack (repositories → pull requests → PR overview → diff
pager) with less/vim keys, syntax-highlighted diffs and inline comment threads.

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

Comments are written in `$VISUAL` or `$EDITOR` (falling back to `vi`). Write above the
`>8` scissors line; everything below it is context and is ignored. Save an empty message
to cancel. Squash and three-way merges open the editor too, for the merge commit message.

Viewed marks are saved in `~/.local/state/rcc/viewed.json` and clear themselves when a
file changes.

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

See [docs/PLAN.md](docs/PLAN.md) for the roadmap.
