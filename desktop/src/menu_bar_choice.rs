//! What the user chose for the menu bar to show of the Mac, and how it looks there.
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use reading::Figure;
pub(crate) use reading::{Form, Paint, Reading};

#[path = "menu_bar_choice_reading.rs"]
pub(crate) mod reading;

/// Everything the user can choose of the menu bar. `Default` is what a new user sees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Choice {
    /// Each reading once, in the order the menu bar shows them from the left.
    readings: Vec<ReadingChoice>,
    pub names: Names,
    pub spacing: Spacing,
    pub text: Text,
    pub text_size: TextSize,
    pub number_color: NumberColor,
    pub track: Track,
    pub graph_style: GraphStyle,
    pub graph_width: GraphWidth,
    pub graph_time: GraphTime,
    pub refresh: Refresh,
}

/// What the menu bar shows of one reading.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ReadingChoice {
    pub reading: Reading,
    /// In the order of `Form::ALL`, which they stand in.
    shows: Vec<Form>,
    pub paint: Paint,
    /// What its number and a graph of more than one line give.
    pub figure: Figure,
}

/// One of a few choices, which a row of buttons offers.
pub(crate) trait Pick: Copy + PartialEq + 'static {
    /// In the order the row has them.
    const ALL: &'static [Self];

    fn label(self) -> &'static str;
}

/// Declares an enum of the choices of one setting, in the order the row has them. The one marked
/// `#[default]` is what a new user has.
macro_rules! picks {
    ($(#[$about:meta])* $name:ident { $($(#[$usual:meta])* $choice:ident: $label:literal),* }) => {
        $(#[$about])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub(crate) enum $name {
            $($(#[$usual])* $choice,)*
        }

        impl Pick for $name {
            const ALL: &'static [Self] = &[$(Self::$choice),*];

            fn label(self) -> &'static str {
                match self {
                    $(Self::$choice => $label,)*
                }
            }
        }
    };
}

picks! {
    /// How a reading says which one it is.
    Names { None: "None", #[default] Letters: "Letters", Symbols: "Symbols" }
}
picks! {
    /// How far the readings stand apart.
    Spacing { Compact: "Compact", #[default] Regular: "Regular" }
}
picks! {
    /// How heavy the numbers are.
    Text { #[default] Regular: "Regular", Bold: "Bold" }
}
picks! {
    /// How large the numbers are.
    TextSize { Small: "Small", #[default] Regular: "Regular" }
}
picks! {
    /// What a number is written in. No one color is every App's, so a reading by App has the menu
    /// bar's here too.
    NumberColor { #[default] MenuBar: "Menu bar", Reading: "Reading's own" }
}
picks! {
    /// What shows how far a bar, a ring or a graph could reach.
    Track { None: "None", #[default] Filled: "Filled", Outlined: "Outlined" }
}
picks! {
    /// How a graph of one color draws.
    GraphStyle { #[default] Area: "Filled", Line: "Line" }
}
picks! {
    GraphWidth { Narrow: "Narrow", #[default] Medium: "Medium", Wide: "Wide" }
}
picks! {
    /// How far back a graph reaches.
    GraphTime { #[default] Minute: "1 minute", TwoMinutes: "2 minutes", FiveMinutes: "5 minutes" }
}
picks! {
    /// How often the bars, the rings and the numbers change.
    Refresh { Second: "1 second", #[default] TwoSeconds: "2 seconds", FiveSeconds: "5 seconds" }
}

impl GraphWidth {
    pub(crate) const fn points(self) -> f32 {
        match self {
            Self::Narrow => 40.0,
            Self::Medium => 60.0,
            Self::Wide => 100.0,
        }
    }
}

impl GraphTime {
    pub(crate) const fn seconds(self) -> u64 {
        match self {
            Self::Minute => 60,
            Self::TwoMinutes => 120,
            Self::FiveMinutes => 300,
        }
    }
}

impl Refresh {
    pub(crate) const fn seconds(self) -> u64 {
        match self {
            Self::Second => 1,
            Self::TwoSeconds => 2,
            Self::FiveSeconds => 5,
        }
    }
}

/// Which way a reading moves in the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    Left,
    Right,
}

impl Default for Choice {
    fn default() -> Self {
        let mut readings: Vec<_> = Reading::ALL
            .iter()
            .map(|one| ReadingChoice::new(*one))
            .collect();
        for choice in &mut readings {
            match choice.reading {
                Reading::Processor => choice.toggle(Form::Graph),
                Reading::Memory | Reading::Graphics => choice.toggle(Form::Bar),
                _ => {}
            }
        }
        Self {
            readings,
            names: Names::default(),
            spacing: Spacing::default(),
            text: Text::default(),
            text_size: TextSize::default(),
            number_color: NumberColor::default(),
            track: Track::default(),
            graph_style: GraphStyle::default(),
            graph_width: GraphWidth::default(),
            graph_time: GraphTime::default(),
            refresh: Refresh::default(),
        }
    }
}

impl Choice {
    /// What `kept`, a choice saved as this one serializes, still says to this build. A later
    /// Flightdeck may have written a choice this one does not have, which leaves the usual one in
    /// its place and says so.
    pub(crate) fn of_kept(kept: &Value) -> Self {
        let mut choice = Self::default();
        of_kept_field(&mut choice.names, kept, "names");
        of_kept_field(&mut choice.spacing, kept, "spacing");
        of_kept_field(&mut choice.text, kept, "text");
        of_kept_field(&mut choice.text_size, kept, "text_size");
        of_kept_field(&mut choice.number_color, kept, "number_color");
        of_kept_field(&mut choice.track, kept, "track");
        of_kept_field(&mut choice.graph_style, kept, "graph_style");
        of_kept_field(&mut choice.graph_width, kept, "graph_width");
        of_kept_field(&mut choice.graph_time, kept, "graph_time");
        of_kept_field(&mut choice.refresh, kept, "refresh");
        if let Some(entries) = kept.get("readings").and_then(Value::as_array) {
            choice.readings = of_kept_readings(entries);
        }
        choice
    }

    /// What to save of it, from which `of_kept` makes it again.
    pub(crate) fn kept(&self) -> Value {
        match serde_json::to_value(self) {
            Ok(kept) => kept,
            Err(error) => unreachable!("a choice has nothing JSON lacks: {error}"),
        }
    }

    /// Each reading, in the order the menu bar shows them.
    pub(crate) fn readings(&self) -> &[ReadingChoice] {
        &self.readings
    }

    /// Those the menu bar shows something of.
    pub(crate) fn shown(&self) -> impl Iterator<Item = &ReadingChoice> {
        self.readings
            .iter()
            .filter(|choice| !choice.shows.is_empty())
    }

    pub(crate) fn of(&self, reading: Reading) -> &ReadingChoice {
        &self.readings[self.place(reading)]
    }

    pub(crate) fn of_mut(&mut self, reading: Reading) -> &mut ReadingChoice {
        let place = self.place(reading);
        &mut self.readings[place]
    }

    /// Whether `reading` has another on that side to change places with.
    pub(crate) fn moves(&self, reading: Reading, way: Move) -> bool {
        self.moves_to(reading, way).is_some()
    }

    /// Has `reading` change places with the one beside it, where there is one.
    pub(crate) fn step(&mut self, reading: Reading, way: Move) {
        if let Some(to) = self.moves_to(reading, way) {
            let from = self.place(reading);
            self.readings.swap(from, to);
        }
    }

    fn moves_to(&self, reading: Reading, way: Move) -> Option<usize> {
        let from = self.place(reading);
        match way {
            Move::Left => from.checked_sub(1),
            Move::Right => Some(from + 1).filter(|to| *to < self.readings.len()),
        }
    }

    fn place(&self, reading: Reading) -> usize {
        let place = self
            .readings
            .iter()
            .position(|choice| choice.reading == reading);
        let Some(place) = place else {
            unreachable!("a choice holds each reading, and lacks {reading:?}");
        };
        place
    }
}

/// Puts what `kept` has under `name` in `field`, which stays where it has nothing this build knows.
fn of_kept_field<T: DeserializeOwned>(field: &mut T, kept: &Value, name: &str) {
    let Some(value) = kept.get(name) else {
        return;
    };
    match T::deserialize(value) {
        Ok(value) => *field = value,
        Err(error) => eprintln!("The menu bar's {name} stays as it is usually: {error}"),
    }
}

/// What `kept`, which is `of` a choice, says to this build, none where it knows nothing of it.
fn known<T: DeserializeOwned>(kept: &Value, of: &str) -> Option<T> {
    let known = T::deserialize(kept);
    known
        .inspect_err(|error| eprintln!("The menu bar leaves out {of} it does not know: {error}"))
        .ok()
}

/// Each reading once: those of `entries` in their order, then those they lack, which show nothing
/// until the user has them.
fn of_kept_readings(entries: &[Value]) -> Vec<ReadingChoice> {
    let mut readings: Vec<ReadingChoice> = Vec::with_capacity(Reading::ALL.len());
    let mut lacks = Reading::ALL.to_vec();
    for entry in entries {
        let Some(choice) = ReadingChoice::of_kept(entry) else {
            continue;
        };
        if lacks.contains(&choice.reading) {
            lacks.retain(|reading| *reading != choice.reading);
            readings.push(choice);
        }
    }
    readings.extend(lacks.into_iter().map(ReadingChoice::new));
    assert_eq!(readings.len(), Reading::ALL.len());
    readings
}

impl ReadingChoice {
    /// One that shows nothing yet.
    fn new(reading: Reading) -> Self {
        Self {
            reading,
            shows: Vec::new(),
            paint: reading.paint(),
            figure: reading.figures()[0],
        }
    }

    /// What `kept` says of a reading, none where it names none this build has. What the reading
    /// cannot do stays out.
    fn of_kept(kept: &Value) -> Option<Self> {
        let mut choice = Self::new(known(kept.get("reading")?, "a reading")?);
        let reading = choice.reading;
        let mut paint = choice.paint;
        of_kept_field(&mut paint, kept, "paint");
        if reading.takes_paint(paint) {
            choice.paint = paint;
        }
        let mut figure = choice.figure;
        of_kept_field(&mut figure, kept, "figure");
        if reading.figures().contains(&figure) {
            choice.figure = figure;
        }
        let shows = kept.get("shows").and_then(Value::as_array);
        let shows = shows.into_iter().flatten();
        let shows: Vec<Form> = shows
            .filter_map(|form| known(form, "a form of a reading"))
            .collect();
        choice.shows = reading
            .forms()
            .filter(|form| shows.contains(form))
            .collect();
        Some(choice)
    }

    pub(crate) fn shows(&self, form: Form) -> bool {
        self.shows.contains(&form)
    }

    /// The forms it has, in the order they stand in.
    pub(crate) fn forms(&self) -> &[Form] {
        &self.shows
    }

    /// Has the menu bar show the reading in `form`, or no longer. One without that form stays as it
    /// was.
    pub(crate) fn toggle(&mut self, form: Form) {
        let shows = |other: &Form| self.shows.contains(other) != (*other == form);
        self.shows = self.reading.forms().filter(shows).collect();
    }
}

#[cfg(test)]
#[path = "menu_bar_choice_tests.rs"]
mod tests;
