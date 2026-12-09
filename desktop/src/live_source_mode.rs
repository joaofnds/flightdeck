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

    pub fn following_label(self, paused: bool) -> &'static str {
        match (self, paused) {
            (Self::Live, true) => "Live",
            (Self::Live, false) => "Pause live",
            (Self::Recorded, true) => "Latest",
            (Self::Recorded, false) => "Pause latest",
        }
    }
}
