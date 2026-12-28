# The whole Mac as plain graphs on one clock

This document holds what is known about how Flightdeck should look and what it is for. It covers the
goal, the designs the owner compared, what they said about each, and the looks they rejected. Read
it before you design a page or change how one looks, and
[design-details.md](design-details.md) before you call one finished. How a graph draws its readings
is in [chart-research.md](chart-research.md), and the colors and the grid are in
[live_board.rs](../desktop/src/live_board.rs).

The owner approved the design on 2026-12-22, after comparing nine whole designs in a browser. Every
page is a near-black dashboard, every graph is a module on one shared clock, and a color means the
same App everywhere.

## It explains the whole Mac, not the fans

The owner set the goal on 2026-12-22: "We need to understand EVERYTHING about the computer. I own my
machine and I have the right to understand what the machine is doing and why." These questions were
drawn from it. The owner did not object to them, and did not confirm them either:

1. What is my Mac doing?
2. Who is behind it?
3. What is that, and why is it running?
4. What did it cause?
5. Is this normal?

Fans that spin up while the owner is across the room are one path through these. The owner has said
four times that work focused on them too much, so test a design on every part of the Mac. No graph
answers the fifth question yet by comparing a reading with its own past.

## Two readers need two first pages

The owner worked heavily with Datadog and Grafana as a platform engineer, and wants density. They
found the full dashboard "so good", and expected "normal users" to find it "intimidating". So the
app opens on Simple, which shows one part of the Mac at a time, and Everything stands beside it.
Nothing has asked for more presets, since the user can arrange the other pages.

## Plain graphs beat every cleverer form

The first four designs told the same recorded half hour in different forms. The owner liked them
all, "but I feel like they take at least for me they take more of my attention and brain power to
actually understand what is going on than looking at just like Grafana-like graphs."

| Design | What the owner said | What became of it |
|---|---|---|
| A day on one clock | Liked, with the others | The strip of the whole recording over the graphs |
| A floor plan of the Mac's parts | "good, but kind of gimmicky" | Dropped |
| A chain from program to heat | "it really helps me visualize it" | Simple's list of where the work went |
| A log of events | "not a good visualizer, but a very nice report tool" | The list of what happened |
| White line for the Mac, a color for each App | Could not read it as fast as Grafana | Lines became stacks |
| Graphite with orange and powder blue | "I don't like the colors nor the layout" | Dropped |
| One graph at a time, light | "I like the designs, but maybe they're too simplified again" | Simple, in dark |
| Every reading as a row, light | The same words, said of both | Not built |
| Editable dashboards, dark | "I really really, really like it" | The app |

## A graph reads fast when its answer is beside it

The owner could not say why the fifth design read slower than Grafana. Drawing the same half hour in
Grafana suggested four causes, and the app avoids them all:

- An App's line and the whole Mac's nearly overlapped. A stack makes its top edge the whole Mac.
- Most graphs did not name their colors. Every graph now names its own.
- The values stood in a table far from the pointer. A card at the pointer lists them.
- Gray bands behind the lines marked when the fans ran, and read as noise.

## The looks the owner rejected

Add to this list when the owner rejects a look.

- A grid of identical outlined cards, or the same button on every card.
- A row of big colored numbers with small labels.
- A different bright color for every metric.
- Paragraphs of explanation under page titles.
- A long sidebar where every page weighs the same.
- The usual generated looks: near-black with one neon accent, cream with a serif, purple gradients,
  glows, monospace or all-caps labels, pill-shaped buttons. Near-black itself is not one of them,
  since the owner picked it over the charcoal gray on 2026-12-28.
- Light mode, a page built around the fans, and a design that shows too little.
- Lines that nearly overlap, graphs that don't name their colors, values far from the pointer, and
  gray bands behind lines.
- A graph that steps under the pointer instead of gliding, that stops while a menu is open, or that
  loses and regains a piece at either edge.
- Colors that change as a graph moves.
- Flat steps in place of a line.
- Browns, olives and pale beiges among the graphs' colors, which made a busy stretch muddy. The
  owner holds up the colors of Datadog and Grafana.
- An equally strong color for every App. A build runs some sixty tools, so each of its peaks turned
  to confetti. Ten soft full colors are for the Apps a reader looks for, and slate blues for the
  many small tools.
- Cores told apart by brightness alone, and a dark green for a core at rest, which looked murky over
  the whole graph. They go from a leaf green over yellow to coral.
- A processor reading told as a number of cores, as in "5.8 cores". It says neither how much of the
  processor that is nor which kind of core did it.

Linear, Resend and Raycast are the level of quality to reach. The owner asked not to copy their
look.

## What nine pairs of screens said about the owner's taste

Each pair of real product screens differed in one thing. The owner picked by first reaction, and
warned: "I am not sure that some of those are things that we should actually copy".

| Contrast | Picked |
|---|---|
| Dense rows, or fewer things with room | Room |
| Told in words, or drawn | Drawn |
| A list of events, or a clock | A clock |
| Levels side by side, or one at a time | Side by side |
| A color for each item, or gray with one color | A color for each |
| Light, or dark | Dark |
| Plain, or with a built object | Plain |
| A map of the whole, or a list that opens | A map |
| Named, or explained | Named |

The picks did not predict the winner. The owner chose room, and then asked for a dashboard with
everything on it. What they said while using a design was the better guide.

## How to put a design in front of the owner

- **Compare whole designs before refining one,** on the same recorded readings, so what differs is
  the design. An earlier attempt refined one design for thirty versions, mostly its drawing of a
  MacBook, which the approved design leaves out.
- **Turn one change on and off.** Switches outside the design let the owner feel which change
  mattered when they could not name it.
- **Have someone fresh read pictures and the goal alone.** Such reviewers found missing seconds
  listed as zeros and two values for the same moment on one screen.
- **Measure the cost in the app.** A browser's timings say nothing about GPUI. A rough copy in the
  app showed that redrawing small graphs each second was affordable and sliding them was not, which
  led to gliding them on macOS layers (chart-research.md, Decision 4).
