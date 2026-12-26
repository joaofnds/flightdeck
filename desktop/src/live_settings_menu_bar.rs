//! The Menu bar section of Settings, where the user sets what the menu bar shows of the Mac and how
//! it looks there. The menu bar changes with each press, so this page draws no picture of it.
use gpui::{
    AnyElement, App, ClickEvent, Context, IntoElement, SharedString, Stateful, Toggled, Window,
    div, prelude::*, px, rgb,
};

use crate::live_board::ink;
use crate::live_controls::{Ground, Lit, action};
use crate::live_dashboard::LiveDashboard;
use crate::live_icons::{Icon, icon};
use crate::live_launch::{menu_bar_choice, menu_bar_choose, menu_bar_said};
use crate::live_settings::{
    Picked, settings_control, settings_group, settings_row, settings_section, settings_value,
};
use crate::menu_bar::MenuBarItem;
use crate::menu_bar_choice::{
    Choice, Form, Move, NumberColor, Paint, Pick, Reading, ReadingChoice, Track,
};

const ROW_HEIGHT: f32 = 32.0;
/// How wide the column of a form is, whose check stands in the middle of it.
const FORM_WIDTH: f32 = 60.0;
const CHECK_SIDE: f32 = 16.0;
/// The edge of a check that is not set, three times as light as the module it stands on.
const CHECK_EDGE: u32 = 0x007b_808c;
/// How far what an open row holds stands from its left edge, where the names begin.
const NAME_LEFT: f32 = 22.0;
const LABEL_WIDTH: f32 = 64.0;
const SWATCH_SIDE: f32 = 14.0;

/// The colors a press sets. Any other comes from macOS's own panel.
const PALETTE: [(&str, u32); 8] = [
    ("Blue", 0x005b_9bff),
    ("Cyan", 0x004f_d0e0),
    ("Green", 0x0066_c98a),
    ("Yellow", 0x00e6_d56a),
    ("Orange", 0x00ff_a64d),
    ("Red", 0x00ff_6b5e),
    ("Pink", 0x00e7_9be8),
    ("Purple", 0x00b5_8cff),
];

impl LiveDashboard {
    pub(crate) fn settings_view_menu_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let choice = menu_bar_choice(cx);
        let mut rows = Vec::with_capacity(choice.readings().len());
        for one in choice.readings() {
            let opened = self.settings.menu_bar_opened == Some(one.reading);
            rows.push(Self::settings_view_menu_bar_reading(one, opened, cx).into_any_element());
            if opened {
                rows.push(menu_bar_look(&choice, one).into_any_element());
            }
        }

        settings_section("Menu bar")
            .child(menu_bar_heading())
            .children(rows)
            .children(menu_bar_rows(&choice))
            .child(menu_bar_end(&choice, cx))
    }

    /// The row of a reading: its name, which opens how it looks, what it reads now and a check for
    /// each form it can take.
    fn settings_view_menu_bar_reading(
        one: &ReadingChoice,
        opened: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reading = one.reading;
        let name = div()
            .id(id(reading, "look"))
            .debug_selector(move || format!("menu-bar-{}-look", reading.name()))
            .role(gpui::Role::Button)
            .aria_label(format!("{}, how it looks", reading.name()))
            .aria_expanded(opened)
            .focusable()
            .tab_stop(true)
            .focus_visible(crate::charts::focus_ring)
            .flex_1()
            .min_w(px(0.0))
            .h(px(ROW_HEIGHT - 4.0))
            .ml(px(-4.0))
            .pl(px(4.0))
            .rounded(px(5.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .lit(Ground::Module)
            .child(div().text_color(rgb(ink::LABEL)).child(icon(if opened {
                Icon::Chevron
            } else {
                Icon::Later
            })))
            .child(div().flex_none().w(px(92.0)).child(reading.name()))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(rgb(ink::LABEL))
                    .child(menu_bar_said(one, cx)),
            )
            .on_click(cx.listener(move |page, _, _, cx| {
                let settings = &mut page.settings;
                let closes = settings.menu_bar_opened == Some(reading);
                settings.menu_bar_opened = (!closes).then_some(reading);
                cx.notify();
            }));

        div()
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .border_t_1()
            .border_color(rgb(ink::HAIRLINE))
            .text_size(px(13.0))
            .child(name)
            .children(Form::ALL.iter().map(|form| {
                let room = div().flex_none().w(px(FORM_WIDTH)).flex().justify_center();
                let takes = reading.forms().any(|other| other == *form);
                room.when(takes, |room| room.child(menu_bar_check(one, *form)))
            }))
    }
}

/// What names a part of the row of `reading`.
fn id(reading: Reading, part: &str) -> SharedString {
    format!("menu-bar-{}-{part}", reading.name()).into()
}

/// What a press that changes what the menu bar shows does.
fn changes(
    change: impl Fn(&mut Choice) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, _, cx| {
        let mut choice = menu_bar_choice(cx);
        change(&mut choice);
        menu_bar_choose(choice, cx);
    }
}

/// What the columns of checks are of.
fn menu_bar_heading() -> impl IntoElement {
    let forms = Form::ALL.iter().map(|form| {
        div()
            .flex_none()
            .w(px(FORM_WIDTH))
            .flex()
            .justify_center()
            .child(form.label())
    });

    div()
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_end()
        .text_size(px(12.0))
        .text_color(rgb(ink::LABEL))
        .children(forms)
}

fn menu_bar_check(one: &ReadingChoice, form: Form) -> impl IntoElement {
    let reading = one.reading;
    let set = one.shows(form);
    let toggled = if set { Toggled::True } else { Toggled::False };
    let id = id(reading, form.label());
    let selector = id.to_string();
    let square = div()
        .size(px(CHECK_SIDE))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .when(set, |square| {
            square
                .bg(rgb(ink::TEXT))
                .text_color(rgb(ink::MODULE))
                .child(icon(Icon::Check))
        })
        .when(!set, |square| {
            square.border_1().border_color(rgb(CHECK_EDGE))
        });

    div()
        .id(id)
        .debug_selector(move || selector)
        .role(gpui::Role::CheckBox)
        .aria_label(format!(
            "{}, {}",
            reading.name(),
            form.label().to_lowercase()
        ))
        .aria_toggled(toggled)
        .focusable()
        .tab_stop(true)
        .focus_visible(crate::charts::focus_ring)
        .size(px(ROW_HEIGHT - 4.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .lit(Ground::Module)
        .child(square)
        .on_click(changes(move |choice| choice.of_mut(reading).toggle(form)))
}

/// How the reading of an open row looks, and where it stands among the others.
fn menu_bar_look(choice: &Choice, one: &ReadingChoice) -> impl IntoElement {
    let drawn = one.forms().iter().any(|form| *form != Form::Number);
    let numbered = one.shows(Form::Number) && choice.number_color == NumberColor::Reading;

    div()
        .pl(px(NAME_LEFT))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .when(drawn || numbered, |look| {
            look.child(menu_bar_look_colors(one, drawn))
        })
        .when(figure_shows(one), |look| {
            look.child(menu_bar_look_figures(one))
        })
        .child(menu_bar_look_order(choice, one.reading))
}

/// Whether another figure of `one` would look otherwise in the menu bar. Only a number gives it,
/// and a graph of one color where it draws each way or both together.
fn figure_shows(one: &ReadingChoice) -> bool {
    let mut figures = one.reading.figures().iter();
    let graphed = one.shows(Form::Graph) && one.paint != Paint::Apps;
    figures.any(|figure| {
        let numbered = one.shows(Form::Number) && *figure != one.figure;
        numbered || graphed && figure.lines() != one.figure.lines()
    })
}

/// A line of an open row, which sets what `label` names.
fn menu_bar_look_line(label: &'static str) -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(px(8.0)).child(
        div()
            .flex_none()
            .w(px(LABEL_WIDTH))
            .text_size(px(12.0))
            .text_color(rgb(ink::LABEL))
            .child(label),
    )
}

/// The colors of `one`, which has none by App unless something but its number is `drawn`.
fn menu_bar_look_colors(one: &ReadingChoice, drawn: bool) -> impl IntoElement {
    let reading = one.reading;
    let paint = match one.paint {
        Paint::Apps if !drawn => Paint::Ink,
        paint => paint,
    };
    let named = [
        ("By App", Paint::Apps),
        ("By level", Paint::Level),
        ("Menu bar", Paint::Ink),
    ];
    let named = named
        .into_iter()
        .filter(|(_, other)| reading.takes_paint(*other) && (drawn || *other != Paint::Apps));
    let named = named.map(|(label, other)| {
        settings_control(id(reading, label), label)
            .picked(paint == other)
            .child(label)
            .on_click(changes(move |choice| choice.of_mut(reading).paint = other))
    });
    let swatches = PALETTE.map(|(name, color)| {
        menu_bar_swatch(reading, name, color, paint == Paint::Fixed(color))
            .on_click(changes(move |choice| {
                choice.of_mut(reading).paint = Paint::Fixed(color);
            }))
            .into_any_element()
    });
    let line = menu_bar_look_line("Color")
        .child(settings_group().children(named))
        .child(div().flex().items_center().children(swatches))
        .child(menu_bar_look_other(one));

    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(line)
        .children(menu_bar_paint_text(one).map(|text| {
            div()
                .pl(px(LABEL_WIDTH + 8.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .text_color(rgb(ink::LABEL))
                .child(text)
        }))
}

/// What no control says of the color of `one`: when it changes by level, and what stays without
/// the colors of the Apps.
fn menu_bar_paint_text(one: &ReadingChoice) -> Option<&'static str> {
    match (one.paint, one.reading) {
        (Paint::Level, Reading::Memory) => {
            Some("Orange once macOS warns of memory, red once it is critical.")
        }
        (Paint::Level, Reading::Battery) => Some("Orange from 20% down, red from 10% down."),
        (Paint::Level, _) => Some("Orange from 80% up, red from 95% up."),
        (Paint::Apps, _) if one.shows(Form::Cores) => {
            Some("Cores stay in one color, since macOS doesn't say which app each one runs.")
        }
        (Paint::Apps | Paint::Ink | Paint::Fixed(_), _) => None,
    }
}

/// One color to pick, as large as a control around it.
fn menu_bar_swatch(reading: Reading, name: &str, color: u32, picked: bool) -> Stateful<gpui::Div> {
    let id = id(reading, name);
    let selector = id.to_string();

    div()
        .id(id)
        .debug_selector(move || selector)
        .role(gpui::Role::Button)
        .aria_label(name.to_owned())
        .aria_selected(picked)
        .focusable()
        .tab_stop(true)
        .focus_visible(crate::charts::focus_ring)
        .size(px(24.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .lit(Ground::Module)
        .when(picked, |swatch| {
            swatch.border_2().border_color(rgb(ink::TEXT))
        })
        .child(div().size(px(SWATCH_SIDE)).rounded(px(4.0)).bg(rgb(color)))
}

/// Opens macOS's panel of colors, beside the color the user picked there.
fn menu_bar_look_other(one: &ReadingChoice) -> impl IntoElement {
    let reading = one.reading;
    let own = match one.paint {
        Paint::Fixed(color) if PALETTE.iter().all(|(_, other)| *other != color) => Some(color),
        _ => None,
    };
    let opens = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
        crate::live_launch::menu_bar_pick_color(reading, cx);
    };

    settings_group().child(
        settings_control(id(reading, "Other"), "Another color")
            .picked(own.is_some())
            .gap(px(6.0))
            .children(own.map(|color| div().size(px(SWATCH_SIDE)).rounded(px(4.0)).bg(rgb(color))))
            .child("Other…")
            .on_click(opens),
    )
}

fn menu_bar_look_figures(one: &ReadingChoice) -> impl IntoElement {
    let reading = one.reading;
    let figures = reading.figures().iter().map(|figure| {
        let figure = *figure;
        let part = format!("number {}", figure.label());
        settings_control(id(reading, &part), figure.label())
            .picked(one.figure == figure)
            .child(figure.label())
            .on_click(changes(move |choice| {
                choice.of_mut(reading).figure = figure;
            }))
    });

    menu_bar_look_line("Number").child(settings_group().children(figures))
}

fn menu_bar_look_order(choice: &Choice, reading: Reading) -> impl IntoElement {
    let steps = [("Move left", Move::Left), ("Move right", Move::Right)];
    let steps = steps.map(|(label, way)| -> AnyElement {
        let moves = choice.moves(reading, way);
        settings_control(id(reading, label), label)
            .child(label)
            .when(!moves, |step| step.opacity(0.4))
            .when(moves, |step| {
                step.on_click(changes(move |choice| choice.step(reading, way)))
            })
            .into_any_element()
    });

    menu_bar_look_line("Order").child(settings_group().children(steps))
}

/// What is the same for every reading.
fn menu_bar_rows(choice: &Choice) -> Vec<AnyElement> {
    let row = |name| Row { name, says: None };
    let said = |name, says| Row {
        name,
        says: Some(says),
    };
    vec![
        row("Names").of(choice.names, |choice, names| choice.names = names),
        row("Spacing").of(choice.spacing, |choice, spacing| choice.spacing = spacing),
        row("Text").of(choice.text, |choice, text| choice.text = text),
        row("Text size").of(choice.text_size, |choice, size| choice.text_size = size),
        said(
            "Number color",
            "By App keeps the menu bar's, since each app has its own.",
        )
        .of(choice.number_color, |choice, color| {
            choice.number_color = color;
        }),
        said("Background", menu_bar_track_text(choice))
            .of(choice.track, |choice, track| choice.track = track),
        said("Graph style", "For graphs of one color.").of(choice.graph_style, |choice, style| {
            choice.graph_style = style;
        }),
        row("Graph width").of(choice.graph_width, |choice, width| {
            choice.graph_width = width;
        }),
        row("Graph time").of(choice.graph_time, |choice, time| choice.graph_time = time),
        said("Update every", "Bars, rings, cores and numbers.")
            .of(choice.refresh, |choice, refresh| choice.refresh = refresh),
    ]
}

/// What stands behind what, and what an outline leaves as it is.
fn menu_bar_track_text(choice: &Choice) -> &'static str {
    let cores = choice.of(Reading::Processor).shows(Form::Cores);
    if cores && choice.track == Track::Outlined {
        "Cores are too thin for an outline, so they stay filled."
    } else {
        "Behind bars, rings, cores and graphs."
    }
}

struct Row {
    name: &'static str,
    says: Option<&'static str>,
}

impl Row {
    /// The row with a control for each choice, of which `now` is set and `set` sets another.
    fn of<T: Pick>(self, now: T, set: fn(&mut Choice, T)) -> AnyElement {
        let name = self.name;
        let controls = T::ALL.iter().map(|one| {
            let one = *one;
            settings_control(format!("menu-bar-{name}-{}", one.label()), one.label())
                .picked(one == now)
                .child(one.label())
                .on_click(changes(move |choice| set(choice, one)))
        });

        settings_row(name, name, self.says.map(str::to_owned))
            .child(settings_group().children(controls))
            .into_any_element()
    }
}

/// How much of the menu bar all of it takes, and the way back to what Flightdeck ships.
fn menu_bar_end(choice: &Choice, cx: &App) -> impl IntoElement {
    let width = cx.try_global::<MenuBarItem>().map(MenuBarItem::width);
    let changed = *choice != Choice::default();
    let reset = action("Reset menu bar").on_click(changes(|choice| *choice = Choice::default()));

    settings_row(
        "menu-bar-width",
        "Width",
        Some("macOS hides all of it where it does not fit beside the notch.".to_owned()),
    )
    .children(width.map(|width| settings_value(format!("{width:.0} points"))))
    .when(changed, |row| row.child(reset))
}
