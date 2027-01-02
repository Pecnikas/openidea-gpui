# Does the harness help?

`run.py` gives Claude Code or Codex the same tasks with different instructions and compares what comes out. The tasks in
`tasks.toml` are changes this repository has already made: the agent gets the problem on the commit before the fix, in a
folder without history, and the tests that came with the fix decide whether it is solved.

| Arm | What the agent finds in the repository |
| --- | --- |
| `bare` | no instructions, hooks or servers |
| `before` | the old `AGENTS.md` of commit f340054d |
| `harness` | the files of `HEAD` (`--harness <commit>` for others) |
| `superpowers`, `ponytail` | `harness` and that plugin |

## Run it

Needs Python 3.11, Rust, about 30 GB of disk and a login of the agent. From the root of the repository:

```sh
python3 .agents/evals/run.py verify                 # once, about half an hour: builds, checks the tasks
python3 .agents/evals/run.py run --agent claude --tasks vfs-rename --runs 1     # a try
python3 .agents/evals/run.py run --agent claude
python3 .agents/evals/run.py run --agent codex
python3 .agents/evals/run.py run --agent claude --arms superpowers,ponytail
python3 .agents/evals/run.py report
```

- A run that is done is not repeated, so an interrupted eval goes on where it was. Logs, results and builds are in
  `../openidea-evals` (`--work`). Delete the folder to start again.
- Use the same `--model` for all arms. One task has up to three builds in a row: leave the machine alone meanwhile.
- The agent works unattended. Claude Code runs in `auto` permission mode and without your own settings, Codex in its
  `workspace-write` sandbox with the hooks of this repository trusted.
- Codex runs with your login but without your `config.toml`, plugins, apps and memories: none of them is in an arm. Name
  what you want from the file: `--model`, and `--config model_reasoning_effort=high`. On Windows also
  `--config windows.sandbox=elevated`, or the sandbox you use.
- Its plugin arms do read your `config.toml`, and note the folders of the tasks as trusted there. Set `CODEX_HOME` to a
  folder with only a login, and install the plugins there first (`codex plugin marketplace add .`,
  `codex plugin add superpowers@openidea`).
- On Windows run it from Git Bash, which has `perl`, keep the path of `--work` short, and switch Developer Mode on: a test
  of `vfs-rename` makes a symbolic link.
- The old commits take SQLx from the address in their own `Cargo.lock`; `verify` needs the network for that.

All six tasks, three arms, three runs are 54 runs for each agent. In a trial of Claude Code on a cloud machine with 4 CPUs the
easiest task took 2 to 3 minutes and $0.80 to $0.90, a harder one 4 to 6 minutes and $1.70 to $2.20. So expect three hours or
more and $50 to $150 for 54 runs, and start with `--runs 1`. Codex was not tried. `--max-usd` and `--minutes` limit one run.

## Read it

`solved` comes first. `message`, `format` and `own test` say whether the agent kept the rules, `unwraps` counts new ones
outside tests, `workspace runs` the builds of everything, which the rules forbid on a machine with little memory. Then the price: `lines` of the change,
`turns`, tokens, dollars (Claude Code only) and minutes, as medians.

With three runs of six tasks an arm has 18 results. That shows a big difference and not a small one: 15 of 18 against 12
of 18 is chance. Keep a part of the harness when it solves more, or solves as much while breaking fewer rules or costing less.
