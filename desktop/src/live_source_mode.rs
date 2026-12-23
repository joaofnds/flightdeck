#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SourceMode {
    Live,
    Recorded,
}

impl SourceMode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Live => "Flightdeck · Live",
            Self::Recorded => "Flightdeck · Recorded",
        }
    }
}
