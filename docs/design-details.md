# What made the approved design read as unfinished

On 2026-12-25 the owner used the approved design and said it "still feels rough, unpolished,
unfinished". Nothing was wrong with the design in [design-direction.md](design-direction.md). The
roughness was in about a hundred details, found by using every page of the app over real readings.
This document holds the rules they came down to. Check a page you build or change against them.

## Numbers that disagree make the reader doubt all of them

- Give a number the same value, unit and decimals in the graph, the list and the card. A process
  that read 4.3 min in the list read 4.2 min on its card, and a reader who sees that checks both.
- Say what a number covers wherever it is not the newest second: "at 07:19:05", "average from 07:09
  to 07:24", "10 s averages". The large graph of a page says it always, the others under the pointer.
- Say how long a peak lasted. "Up to 814 MB/s" beside a graph that ends at 400 looks like a mistake,
  and "in its busiest second" does not.
- Never call a mean of minutes a highest, and never say "every" of a list that keeps the busiest.
- Say of how much where the Mac has an end, as in "22 of 48 GB", and let no axis pass that end,
  except where programs asked for more memory than there is. Mark the end there, and say by how much.
- Say a unit once where readings share it, such as over a column or at the end of an axis. Where the
  recording has a gap, say once that nothing was read, and not of each line.
- Keep zeros and dashes quiet, so that the readings stand out.

## An App has one color, everywhere and for good

- Keep it over every page, range and run. A color that moved was the detail the owner minded most.
- Let two large Apps that got one color while apart part ways as Flightdeck starts, before either is
  drawn. Side by side under one color they read as one App, in the graph, its key and the list.
- Give every App one can see in a graph its own layer. A graph that names six and grays the rest has
  to pick again as they change, and each pick repaints what is already drawn.
- Let the color mean the App. What has no App of its own stays gray, a sum of several Apps has a
  swatch of several colors, and a single App or process looked at alone keeps the only color on the
  page.
- Give every shade and mark a key, as colors have, and keep large areas darker than the lines.
- Keep alarm colors for what is wrong. A calm state is never the brightest bar.

## A graph never stops or jumps

- Let nothing the reader does stop the graphs or shift them, but picking a second, which stops them
  where they are. Opening a menu, scrolling, resizing, arranging the page and changing it leave
  them moving.
- Mark the second the user holds by one line, on the point it is read from. A box a second wide with
  a cursor beside it read as two or three lines at most ranges.
- Mark a stretch being picked on every graph, say its times and length at the pointer, and follow the
  pointer wherever it goes. The readings of the second under it are not what the reader asks for then.
- Draw no second in view a second time in another place, height or color. The edges give and take
  back nothing.
- Let the clock move the graphs on where a reading is late, and leave its seconds blank until it
  comes. A graph that waited for it stopped and then rushed, which read as a stutter.
- Stand no graph ahead of the clock to fill its plot. Where its range began before its readings, that
  time is blank.
- Let the range of a recording younger than it grow a few times, each in one frame with its readings
  and with room for what comes. One that grew every minute looked as if the graph shrank by itself.
  Do the same where Flightdeck was closed for longer than the range, since a sliver at the edge of an
  empty graph read as an app that takes minutes to load.
- Draw no reading from before Flightdeck was closed as the Mac's now. The graphs cleared a second
  later, which read as readings lost. Where the range reaches back past the pause, have them stand at
  their own time from the first frame, and leave out what the headings read until the recorder has
  two seconds to tell a rate from. The range and the titles of that frame are the ones that stay.
- Show the present in the first frame of a page that comes back from Settings, the Dock or another
  window. Graphs that stood a moment as they were left and then leapt read as a fault.
- Have a graph no one sees stand where a graph in view would, since macOS shows its last picture
  while the window comes back.
- Draw a point only once all of its seconds are read, since a mean that is still filling changes
  shape every second.
- Prove both with `flightctl`'s `motion` command, since the eye missed what the owner then saw.

## Things stand on one line

- Start the plots of a row on one line, and give every graph one place for its key and one margin
  for its labels.
- Hold the tabs and the time controls still from page to page and range to range.
- Set a heading over the column it names, and a reading beside the name its row already has.
- Fill the window. A page shorter than it grows its rows, up to twice their height.
- Start a line at the left edge of its graph, and end the axis clear of the highest peak.
- Give one range the same first and last moment on every page, in the bar and in every heading.
- Draw what ran for a second as a column at least four points wide. A dot of the same reading was
  lost beside the others, and a line one point wide read as a needle.

## What does not fit drops out whole

- Leave out a reading, then a name, before cutting either in half, and count the names left out, as
  in "+2".
- Fade a word that passes an end of its graph as a whole, and never let the end cut it. "Not in use"
  read "use" at the left of a graph, and nearly every live one had "00" where a time had been. Fade
  it in half a second at any range, since one that faded by its place stood half drawn for long.
- Leave out the last thing a line says before any part of it, since "ahead at 2…" reads as a number.
- Give names the room first. Drop a hash or a prefix that names share, and drop bars before letters.
  Cut the middle out of one still too long, since the helpers of an App and the builds of a program
  differ at the end. An opened App listed "T3 Code (Beta) H…" twice.
- Fade a list only at an edge with more rows behind it.
- Label a graph's time at least twice, on even steps, and let no two labels touch.
- Give a hidden button no room. One cut every name in a list short.

## Words are ones a person would say

- Write "node did 55% of the processor's work", not a field's name and its value.
- Name a length in the unit people use for it, and a range the same way in the menu, the bar and the
  headings.
- Leave out what the reader cannot use, such as an ID only the program needs, and a column or a row
  that says nothing.
- Explain under the pointer. On the page, a sentence is for something wrong.

## A list answers before it is asked

- Fill it with the busiest first instead of waiting for a search, and never let it blink or give up
  because the Mac is busy. A graph's data lists its Apps so too. In the order of the graph's layers
  the second largest App of a minute stood in row 46 of 72.
- Keep each row where it is while the pointer moves among them or scrolls them, with its readings
  going on, and put them in order again once the pointer leaves or rests. Rows that changed places
  every other second had a press single out another App than the one aimed at.
- Move a row only to pass one that says less. Rows that say the same keep the order they had, since
  most of a graph's data reads under a tenth and changed places every second. Putting those by name
  moved more rows still, each time one of them came to say more or less.
- Show when each process ran as a bar on the graphs' clock.
- Open details beside the list they came from, with at least the readings its columns give.
- Make a pressed row lead to the graphs, and let Escape or a second press undo it.
- Say "Whole Mac" on the graphs that cannot follow the App or process looked at.
- Put what is still going over what is over, and name it with what it takes and since when. A program
  that takes a little more memory every minute, or keeps one of many cores busy, stands out in no
  range, however far back a reader looks.
- Flag only what a person would act on. The rules for it named one program over a week of the
  owner's Mac, the one that had filled its memory.

## A page never empties while it reads

- Keep the old page, rows or results in place until the new ones are read, so that nothing blinks.
- Show a graph still being read as its title alone. A line at zero there is a made-up reading.
- Say that something is being read only after half a second of it, since a word that flashes past
  reads as a fault.
- Draw the surfaces of a page or a card from its first frame, so that its readings fill it and never
  move it. Judge whether the recording is late only once the page has read it again.
- Change everything a press or a step asks for in one frame, and hold that frame up to a fifth of a
  second for its readings. A part of the page that catches up a moment later reads as a flash. Have
  the window draw the graphs of that frame too, since those macOS moves reach the screen before it.
- Turn to a page as the button goes down on its tab, as Safari and Finder do, and read the page from
  the moment the pointer comes to the tab. A hand takes a tenth of a second or more from one to the
  other, which is about what the read takes, so the page is there with the press.
- Name what was picked on the control that picks it in that frame too, however long its readings take,
  and never go back to the name before it.
- Carry the graphs along with a drag on the strip, one read after another, since the user finds a
  time by what the graphs show at it. While the pointer moves, draw them from longer averages, since
  they then change two to four times as often, and nobody reads a graph's detail as it goes by.
- Read every graph of a dashboard, those out of view too, so that none scrolls in empty. It costs
  the app nothing measurable beside reading those in view.
- Leave every graph where it stands when the user pauses or holds a second, at any range, and go
  from there to the newest readings in one picture, however long it lasted. A small graph is a point
  behind a wide one, so mark a second it is yet to draw at its right edge. Shifting it to show that
  second moved every small graph by up to 8 points as the left arrow began a hold.
- Let a graph glide to its next value scale only while that keeps its lines sharp. A picture
  stretched many times is a blur, which flashed over the traffic graph as each download began.
- Count a press of Enter made before the results came, and act on it when they do.
- Settle within a tenth of a second at a quarter hour and within half a second over a day, and name
  each action that takes longer.

## Controls wait to be needed

- Keep one that is seldom used quiet until the pointer is near it, and leave out one that leads
  nowhere, such as Back on the first range.
- Ring the focus only while the keyboard moves it.
- Light a control by one shade under the pointer and by two while it is pressed, and keep a picked
  one as light as a pressed one. A tab under the pointer that outshone the page's own read as picked.
- Keep the arrow over every button, as the Mac does, and the text cursor over a field.
- Let Escape undo the last thing alone: the card, then the text searched for, then the page.
- Open a menu right under its button.
- Name a button under the pointer with the key that does the same, and only while the key would. A
  shape alone told nobody what it does, and nothing else in the app tells of a key.
- Ask before a press deletes readings, beside the control that was pressed, and ask nothing where the
  recording holds none it would delete. One press of the minus in Settings used to delete a day.

## How the details were found

- Use every page the way the owner would, at a minute, a quarter hour, four hours and a day, in a
  narrow and a wide window, on a busy and a resting Mac, and on a recording that has just begun.
- Walk every page again on the build that ships, since a fix can break what the walk before it saw.
  Ten faults stood in one release whose measurements and random presses all passed.
- Look into a measurement that is off once in fifty, since what comes every two minutes is no
  chance. A graph's step of two pixels was that rare, and its cause was a width half a pixel off.
- Count how often names and rows change places over half a minute, since no picture shows it.
- Walk the same pages twice and compare what should not have changed. Colors that moved were missed
  in single pictures and found by a list of each App's color at every step.
- Look at the pictures at full size, since labels that touch and cut letters vanish in small ones.
- Compare each number on the page with every other place that gives it.
- Take a picture the moment after each press as well as once the page has settled, since blank and
  half-drawn pages show only in the first.
- Time every action over a full day, not only each page. Following one process took over 100 s
  there while each page settled in half a second.
- Read the app's memory while each action runs, after a walk over every page. Listing a day's
  processes took it to twice its limit for two seconds, and nothing on the page showed it.
- Take the picture macOS shows, with `flightctl`'s `capture`, and not only the one the window draws.
  Charts move on layers of their own, and an opaque ground over one hides it in that picture alone.
- Film a pause that lasts longer than half the range, and a graph whose readings grow fifty times.
  Each drew wrong pictures for a quarter of a second that no single picture showed.
- Hold each button down for a picture, since one that never looks pressed shows in no other.
- Press each control that can lose something twice in a row, since what the page knows of the
  recording can change with the first press.
- Follow something that ran for under a second, and open the recording of a Mac that slept. Both draw
  a reading with nothing beside it.
