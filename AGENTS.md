@GLOSSARY.md

Before you write or review code in this repository, read docs/coding-style.md in that
turn. It outranks ~/.agents/rulebook/coding-style, ~/.agents/rulebook/engineering.md and
~/.agents/rulebook/testing wherever they disagree, and the hard lines of
~/.claude/CLAUDE.md outrank it.

Before you propose or make a change to how a chart draws its readings, read
docs/chart-research.md, since it records the CPU card's job, the drawings already ruled out
with what ruled each out, and the decisions still open.

Put each check where `.github/workflows/check.yml` runs it. Add nothing that runs on a
contributor's machine without their asking, such as a git hook or a `rust-toolchain.toml`,
which makes rustup install that toolchain, since what runs there is theirs to choose.
