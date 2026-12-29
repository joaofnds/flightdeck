//! How often the window says what the Mac does now, which the user sets in Settings. The recording
//! keeps one reading a second whatever they set.
use std::time::Duration;

use gpui::{Context, IntoElement, prelude::*};

use crate::live_dashboard::LiveDashboard;
use crate::live_settings::{
    Picked, settings_control, settings_group, settings_row, settings_section,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Updates {
    /// As often as the recorder reads the Mac.
    #[default]
    Once,
    Twice,
    FourTimes,
}

impl Updates {
    pub(crate) const ALL: [Self; 3] = [Self::Once, Self::Twice, Self::FourTimes];

    pub(crate) const fn per_second(self) -> u32 {
        match self {
            Self::Once => 1,
            Self::Twice => 2,
            Self::FourTimes => 4,
        }
    }

    pub(crate) fn of_per_second(per_second: u32) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|updates| updates.per_second() == per_second)
    }

    /// How far one update is from the next.
    pub(crate) fn period(self) -> Duration {
        Duration::from_secs(1) / self.per_second()
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Once => "Once a second",
            Self::Twice => "Twice",
            Self::FourTimes => "4 times",
        }
    }

    const fn selector(self) -> &'static str {
        match self {
            Self::Once => "updates:1",
            Self::Twice => "updates:2",
            Self::FourTimes => "updates:4",
        }
    }
}

impl LiveDashboard {
    pub(crate) fn updates_choose(&mut self, updates: Updates, cx: &mut Context<Self>) {
        self.updates = updates;
        self.files_between_let_go();
        cx.notify();
    }

    pub(crate) fn settings_view_updates(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let group = Updates::ALL
            .into_iter()
            .fold(settings_group(), |group, one| {
                let control = settings_control(one.selector(), one.name())
                    .picked(self.updates == one)
                    .child(one.name())
                    .on_click(cx.listener(move |page, _, _, cx| page.updates_choose(one, cx)));
                group.child(control)
            });
        let says = "How often the present numbers change. Reading the Mac more often takes more of \
                    the processor while the window shows, and the recording keeps one reading a \
                    second either way.";
        settings_section("Window")
            .child(settings_row("updates", "Updates", Some(says.into())).child(group))
    }
}
