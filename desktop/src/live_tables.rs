use gpui::{Context, IntoElement, div, prelude::*, px, rgb};

use crate::charts::MUTED;
use crate::live_controls::control;
use crate::live_dashboard::{LiveDashboard, Picker, toggle};
use crate::live_views::chrome::select;

/// The picker's choice that shows the histories of every process group.
pub(crate) const ALL_PROCESS_GROUPS: &str = "All process groups";
/// The process groups the picker offers.
pub(crate) const PROCESS_GROUP_CHOICES_MAX: usize = 512;

const COLUMNS_MAX: usize = 32;
const _: () = {
    assert!(COLUMNS_MAX >= 4);
};

impl LiveDashboard {
    /// The prototype's Process group picker above the process histories, with the histories'
    /// state beside it and the readings no source records per process below.
    pub fn process_group_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.process_group_selected();
        let selector = format!("process-group-picker:{selected}");
        let state = self.process_group_state();
        let picker = div()
            .flex()
            .items_center()
            .h(px(44.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .w(px(340.0))
                    .text_size(px(13.0))
                    .child("Process group")
                    .child(
                        div().debug_selector(move || selector.clone()).child(
                            select(&selected, 244.6)
                                .debug_selector(|| "process-group-picker".into())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.process_group_picker_press(cx);
                                })),
                        ),
                    ),
            )
            .child(
                div()
                    .ml(px(12.0))
                    .debug_selector({
                        let state = state.clone();
                        move || format!("process-history-state:{state}")
                    })
                    .text_size(px(11.0))
                    .text_color(rgb(MUTED))
                    .child(state),
            );

        let mut bar = div().flex().flex_col().gap(px(6.0)).child(picker);
        if self.picker == Some(Picker::ProcessGroup) {
            bar = bar.child(self.process_group_options(cx));
        }
        bar
    }

    /// Opens the Process group picker, or closes it where it was open, as a press on it does.
    pub(crate) fn process_group_picker_press(&mut self, cx: &mut Context<Self>) {
        self.picker = toggle(self.picker, Picker::ProcessGroup);
        self.rebuild();
        cx.notify();
    }

    /// Shows the histories of the process group with key `group`, or of every group for none,
    /// and closes the picker, as a press on the picker's choice does.
    pub(crate) fn process_group_pick(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        self.picker = None;
        self.select_executable(group);
        self.rebuild();
        cx.notify();
    }

    /// The line beside the picker: what the process histories cover, or why a group has none.
    pub(crate) fn process_group_state(&self) -> String {
        self.process_history_state()
            .unwrap_or_else(|| "Process histories · grouped by name, not PID".into())
    }

    /// What the picker names: the group the histories show, or that they show every group.
    pub(crate) fn process_group_selected(&self) -> String {
        let Some(key) = self.displayed_group() else {
            return ALL_PROCESS_GROUPS.into();
        };

        self.reading_executables()
            .iter()
            .find(|group| group.key == *key)
            .map_or_else(
                || "Selected group is not on this process page".into(),
                |group| group.name.clone(),
            )
    }

    fn process_group_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut options = div().flex().flex_col().gap(px(2.0)).max_w(px(360.0)).child(
            control(ALL_PROCESS_GROUPS)
                .debug_selector(|| "all-process-groups".into())
                .on_click(cx.listener(|this, _, _, cx| this.process_group_pick(None, cx))),
        );
        for group in self
            .reading_executables()
            .iter()
            .take(PROCESS_GROUP_CHOICES_MAX)
        {
            let key = group.key.clone();
            let selector = format!("process-group-option:{}", group.name);
            options = options.child(
                control(&group.name)
                    .debug_selector(move || selector.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.process_group_pick(Some(key.clone()), cx);
                    })),
            );
        }
        options
    }

    /// CPU sample coverage for a named group, or the reason its history is unavailable.
    fn process_history_state(&self) -> Option<String> {
        let filter = self.displayed_group().map(String::as_str);
        crate::live_process_history::filter_reason(filter)
            .map(Into::into)
            .or_else(|| self.incident_status())
    }
}
