# Contributing to OpenIDEA GPUI

These rules apply to everyone, and to any coding agent working on their behalf.
Project layout, coding rules, commands and checks are in [AGENTS.md](AGENTS.md).

## Set up the clone

Run `.githooks/setup.sh` once after cloning (on Windows from Git Bash; Claude Code and Codex run it once you trust the
folder and its hooks). It turns on the hooks in `.githooks/`, which check a commit in well under a second:

- `commit-msg`: the title is a [Conventional Commits](https://www.conventionalcommits.org/) one, and the message is in English;
- `pre-commit`: the author is a person, the added text and comments are in English, and nothing new points at the
  project this one was forked from;
- `pre-push`: no commit of an agent's own account goes out.

CI runs the same checks (`scripts/check-contribution.pl`) on every pull request.

## Language

Everything in the repository and on GitHub is in English: code, comments, documentation, commit messages, branch
names, issues, pull requests and their comments, release notes. Translations of the interface
(`crates/ide-gpui/data/`) and samples of other scripts in tests are data, not text; in prose put them in `backticks`.

## Commits

- A commit is by the person who answers for it, also when a coding agent wrote it. `setup.sh` sets that author for an
  agent's clone; elsewhere set `git config author.name` and `git config author.email`.
- Title: `fix(editor): keep the caret visible after folding`. Types: `feat`, `fix`, `perf`, `refactor`, `docs`, `test`,
  `ci`, `build`, `chore`, `style`, `bench`, `revert`.
- Say why in the body when the title doesn't.

## Branches

- Branch from `main`: `feature/…`, `fix/…`, `chore/…`. Work for a release that is being put together goes into its
  `release/x.y.z` branch.
- Delete a branch when its pull request is merged. Branches for a trial run (`check/…`) go when the trial is over.
- Never force-push `main`, a release branch, or a branch someone else works on.

## Independence

OpenIDEA GPUI began as a fork of [OpenIDEA](https://github.com/l0ng-ai/openidea) and is now a project of its own.

- Don't make it build from, download from or link to the original project: dependencies, update and plugin
  addresses, issue trackers and documentation links are this project's own.
- Changes are no longer ported from it. Issues are about how this app behaves, not about matching the other one.
- The origin stays on record: `NOTICE`, the license section of `README.md`, and the history. Code taken from any other
  project needs a compatible license, its source in the commit message, and an entry in `NOTICE` or
  `THIRD_PARTY_LICENSES.md`.

## Issues

- One problem or request per issue. Use the issue forms.
- Bugs: steps that reproduce the problem from a fresh start. A minimal sample
  project is the fastest way to get a fix.
- Features: state the problem and the acceptance criteria. Agree on a larger one with
  a maintainer in the issue before you build it.
- Labels track status: `needs-info` waits on the reporter, `needs-decision` waits
  on a maintainer, `needs-manual-check` and `needs-macos` wait for someone to try it on a
  real machine. `area:…` and `lang:…` say what it is about, `size:…` how much work it is.

## Pull requests

- One problem per PR. If it resolves an issue, link it with `Closes #123`.
- Reproduce the problem first, or write a test that fails before the fix.
- Fix the cause, and check whether the same cause breaks anything nearby.
- Keep the diff focused. Unrelated refactors go in their own PR.
- Title: as for a commit, e.g. `fix(editor): keep the caret visible after folding`. A release
  is `Release 0.5.0: …`.
- Fill in the template. Keep the description short and in plain words. If it
  doesn't fit in a few sentences, the PR is probably too big.
- **How it was verified** is required: the commands you ran and their results,
  and what else the change could affect. Changes to what users see need before/after
  screenshots; multi-step interactions need a recording. UI that goes away with a removed
  feature, copy-only and non-visual changes don't; write "No visible change" and say what
  you checked instead. [The `pr` skill](.agents/skills/pr/SKILL.md) lists the evidence for each kind of
  change (tests, `language_smoke` output, perf numbers, real-machine logs…).
- Changes to what users see follow [DESIGN.md](DESIGN.md) and the existing UI: `theme.rs`
  colours and metrics, existing views, both themes, keyboard access. Restructuring a layout or navigation
  needs a maintainer's decision first.
- If a change needs a product decision you can't make, ask in the issue and stop
  rather than guessing.

Plugins: pull requests here add or change official plugins (`plugins/official/`)
and the plugin API. Community plugins live in their authors' repositories;
see [`plugins/README.md`](plugins/README.md) § 8.1.

The check **Contribution rules** fails when a commit, the title, the description or an added line breaks the rules
above, and says which. Another check adds `needs-info` when the verification section is missing, or when the PR changes UI files and the section has neither a screenshot nor a recording nor "No visible change". It removes the label once that's fixed.
