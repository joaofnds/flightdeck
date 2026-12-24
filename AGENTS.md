@GLOSSARY.md

Before you write or review code in this repository, read docs/coding-style.md in that
turn. It outranks ~/.agents/rulebook/coding-style, ~/.agents/rulebook/engineering.md and
~/.agents/rulebook/testing wherever they disagree, and the hard lines of
~/.claude/CLAUDE.md outrank it.

Before you propose or make a change to how a chart draws its readings, read
docs/chart-research.md, since it records the CPU card's job, the drawings already ruled out
with what ruled each out, and the decisions still open.

Before you design a page or change how one looks, read docs/design-direction.md, and add any
look the owner rejects to its list.

Verify a change to the desktop app by command, through `flightctl` as `desktop/README.md`
describes. Do not use computer use, or a pointer or accessibility tool such as
`agent-desktop`, to verify it, since they take the Mac's pointer and focus and a command's
reply states the reading exactly. Take a picture of the window only with `flightctl`'s
`screenshot`. When the direction asks to see the app driven, send `show`, since a driven
window starts hidden. Where no command reads or does what the check needs, add that command
as part of the change, since the change is not verified without it. Paste the commands and
the replies that show the result on the work's card, and name there whatever no command
could verify.

Put each check where `.github/workflows/check.yml` runs it. Add nothing that runs on a
contributor's machine without their asking, such as a git hook or a `rust-toolchain.toml`,
which makes rustup install that toolchain, since what runs there is theirs to choose.
