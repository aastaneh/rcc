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

Viewed marks are saved in `~/.local/state/rcc/viewed.json` and clear themselves when a
file changes.

## IAM permissions

Read-only review needs `codecommit:ListRepositories`, `ListPullRequests`,
`GetPullRequest`, `GetDifferences`, `GetBlob`, `GetCommentsForPullRequest`,
`GetPullRequestApprovalStates` and `EvaluatePullRequestApprovalRules`.

## Building

```sh
cargo build --release     # binary at target/release/rcc
cargo test
```

See [docs/PLAN.md](docs/PLAN.md) for the roadmap.
