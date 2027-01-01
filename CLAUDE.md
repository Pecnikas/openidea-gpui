@AGENTS.md

## Claude Code

- `cargo` builds and tests can outlast the 10 minute limit of a command: use `run_in_background`, and don't poll.
- A hook formats Rust files after each edit. Don't run `cargo fmt` while you iterate.
- Don't install the plugins this repository offers unless asked: `claude plugin install <name>@openidea --scope project`.
- Give a subagent a narrow question and the crate to look in. Only one agent builds at a time.
