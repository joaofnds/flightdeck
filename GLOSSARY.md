# Glossary

**Recording**: the readings kept so the user can return to an earlier second. A recording
continues across collector restarts.

**Retention period**: how long the recording keeps its readings, which the user sets in
minutes, hours or days. A reading older than the retention period is deleted. The recording keeps
every second for a day at most. Where the period is longer, an hour older than a day keeps the mean
and the highest reading of every ten seconds, of the whole Mac and of each App, and nothing of a
single process.

**Range**: the stretch of the recording the charts show, from its oldest second to its newest,
which the user picks from the range choices or by zooming into a chart selection.

**Hold**: the user's pause on one second of the recording, made by picking a second or a range
on a chart, by picking a line's highest reading in its Data table or by pausing, so that every
page shows that second's readings rather than the live Mac's until the user lets go. The charts
keep the range they showed when the hold began, and the recording goes on collecting. The held
second is the second a hold names. Where the recording keeps ten seconds together, a hold shows
what it keeps of the ten the held second is in.

**Tick**: one scheduled collection of the Mac's readings. A missed tick has no readings.

**Minute file**: a sealed, immutable file of the seconds one run read in one wall minute of the
recording. A run may write several for one minute, any of them may hold fewer seconds than the
minute, and a minute with no second is not saved.

**App**: the outermost `.app` bundle a process runs from, such as Brave Browser with all
its helper processes. Processes outside any bundle group by executable name, so eleven
`claude` processes are one app. macOS refuses the readings of some processes, such as
`WindowServer`, and gives only their resource coalition's totals. While it gives no reading of
any process of a coalition, the totals count for the App of the coalition's oldest process,
which gets CPU, disk, energy and wakeups from them. macOS totals no memory, so that App's memory
is what macOS's own `top` lists for the coalition's processes, read once a minute.

A **process** keeps its PID for its entire **lifetime**, from start to exit. macOS can
give that PID to another process after the first exits. Within one boot, the kernel
gives each process a unique ID.

A **program image** is the executable running in a process. An `exec` replaces the image
and changes the PID version while the same process continues. The first observation of
the new image can be later than the `exec`.

**Fork**: one process starting another, whether by copying itself (`fork`) or by starting
another program in one step (`posix_spawn`). An `exec` starts no new process, so it is not
a fork.

**What started a process**: the App a process counts for by its start, however many programs lie
between them, so a compiler that a shell in an editor ran counts for the editor. An App counts for
itself, and so does a program macOS started on its own. It is the App of the first process of the
process's resource coalition, and stays the same once that process is gone. Where that process was
gone before the collector started, it is the App of the oldest process left, and where its program
could not be read, nobody is said to have started the others.

**Super cores and performance cores**: the two CPU core clusters of the M5 Pro. Super
cores are the faster cluster. macOS names them in `sysctl hw.perflevel0.name` and
`hw.perflevel1.name`. Older Apple chips call the pair performance and efficiency cores.

**Resident memory**: the memory a process has in RAM right now. Pages shared between
processes count once for each of them, so the resident memory of all processes adds up
to more than the machine uses.

**Memory footprint**: the memory macOS charges a process for, which Activity Monitor shows as
the process's memory. Unlike resident memory, it counts what macOS compressed or moved to swap,
and it leaves out memory the process gave back for macOS to reclaim. Shared memory counts in
the footprint of every process that touched it, so footprints, like resident memory, add up
to more than the machine uses.

**App memory**: the memory apps asked for themselves, not counting what macOS may discard
when memory runs short. Activity Monitor shows the same quantity under that name.

**Compressed memory**: memory macOS has compressed in RAM so it takes less room, which
puts off moving memory to swap.

**Swap**: memory macOS has moved from RAM to disk because RAM ran short. Swap that keeps
growing means the machine needs more memory than it has.

**Memory pressure**: macOS's own verdict on memory, from normal through warning to
critical. At warning and at critical it tells apps to use less memory. Compressed memory
and swap stay in use at normal too, so neither alone means the pressure is up.

**Page-in and page-out**: memory read in from disk because it was not in RAM, such as an
app's code, and memory written back out. macOS also counts the reads and writes of swap
on their own, as swap-ins and swap-outs.

**Thermal state** is the heat assessment macOS gives apps through Foundation. It runs
from nominal through fair and serious to critical.

**Thermal pressure** is a separate system signal. Its levels run from nominal through
moderate, heavy and trapping to sleeping. Neither scale measures temperature in degrees
or identifies the cause of a slowdown.

**SMC**: the System Management Controller, the part of the Mac that measures its
temperatures, fan speeds and power draw. It names each reading with a four-character key.

**Load average**: the work running or waiting for a CPU, averaged over 1, 5 and 15
minutes. Above the core count, work waits for a core.

**Frequency**: the clock a CPU core or the GPU runs at. macOS moves each between a fixed
set of frequencies as the work changes.

**Battery health**: what the battery holds when full, as a share of what it was designed
to hold, and the charge cycles it has been through. A new battery can hold more than its
design, so the share can pass 100%.

**External traffic**: network bytes on any interface other than loopback, which includes
VPN tunnels and virtual machine bridges. Traffic between processes on this Mac is not
external. macOS counts that of the whole Mac at its interfaces and that of each process at its
connections. An interface also carries what no process sent or received, so the Apps can add up to
a little less than the Mac.

An **open file descriptor** is a number a process uses to refer to an open file, socket
or other resource. The same process can reuse the number after closing it.

A **network endpoint** is one end of a connection or a listening socket, identified
by its transport, address and port. A listener can have a local endpoint without a peer.

**Kernel time**: CPU time macOS spends on its own work. The part its own threads spend counts
for the App `kernel_task`.

**Energy**: what the chip spent running a process, in joules. Energy per second is power,
in watts.

**Rate**: how fast a counter, such as a process's CPU time or the bytes it read from disk,
grew between two ticks, its change divided by the time between them. A process that started
between them began with every counter at zero, so its first reading, or its last one if it exited
first, is its change. An App's rates come only from two ticks in a row of one collector
run, so the first tick after a missed tick or a collector restart has none.

**Idle wakeup**: a process making the chip run again while all of it rested, which costs battery. A
busy Mac's chip seldom rests, so it has few.

**Lifetime CPU time** is the user and system CPU time a process accumulated from its start
through exit. It includes the work already counted in changes between ticks.

An **observed minimum** is the cumulative CPU time measured at the last trusted
reading of a process whose final total is unavailable. The process may have used
more CPU before it exited. A measured zero is different from a missing reading.

**Peak**: a reading that went well past the readings beside it. A chart keeps the exact
reading, so its Data table gives each line's highest reading and holds it, even where another
run read the same wall second.

**Resource coalition**: the group macOS puts a process in together with related
processes. macOS keeps CPU time, energy, disk bytes and GPU time per coalition, and a
process's CPU time stays in those totals after it exits. A coalition and an App are
separate groupings, so a coalition's totals count for an App only while macOS gives no reading
of any of its processes.

**Point**: one place on a line chart, where the time it stands for ends. A reading of a tick
stands at the end of the second it was taken in, and a report the collector writes every few
ticks stands at the second Flightdeck read it, the end of the seconds it covers. Where a
chart's range holds more seconds than its plot has room to draw apart, it splits its time into
spans of a few seconds, so a wider plot draws shorter spans. Each span draws as one point at
the mean of its readings, each counted for the seconds it covers, or where the user picks it,
at the mean of the busiest shorter stretch among them or at the highest second. Over a range longer
than three hours both of these give the busiest minute, or the busiest ten minutes where the range
is so long that nothing shorter is read. The chart shows no point before the span it stands for is
whole. A reading that covers more than one span is a point of its own, and so is each reading of a
span where an App starts or stops on a stacked chart. A chart breaks its line where a reading is
missing, such as at a missed tick, and no mean reaches across the break, so each side of it draws
the mean of its own readings in the span. The older readings of a chart that reaches back more than sixteen minutes stand ten
seconds apart, and each covers its ten seconds. Each is the mean over the seconds of its ten
that the recording holds, and the highest reading of the ten is kept beside it, for the whole Mac
and for each App, so a peak stays findable as it ages. A chart of states fills each second a
reading covers. The cell of an older reading shows the highest state macOS gave in its ten seconds,
and for the fans and the battery the state their mean is in.
