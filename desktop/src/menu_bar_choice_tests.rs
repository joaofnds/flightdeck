//! Goal: the menu bar shows what the user chose, however old or new the build that saved it.
//! Method: each test changes a choice or reads one back from what a file would hold.
use serde_json::json;

use super::*;

/// What `choice` shows, by reading.
fn shows(choice: &Choice) -> Vec<(Reading, Vec<Form>)> {
    let shown = choice.shown();
    shown
        .map(|one| (one.reading, one.forms().to_vec()))
        .collect()
}

#[test]
fn a_new_user_sees_the_processor_by_app_and_bars_for_memory_and_graphics() {
    let choice = Choice::default();

    assert_eq!(
        shows(&choice),
        [
            (Reading::Processor, vec![Form::Graph]),
            (Reading::Memory, vec![Form::Bar]),
            (Reading::Graphics, vec![Form::Bar]),
        ]
    );
    assert_eq!(choice.of(Reading::Processor).paint, Paint::Apps);
}

#[test]
fn a_choice_comes_back_from_the_file_as_it_was_saved() {
    let mut choice = Choice {
        names: Names::Symbols,
        spacing: Spacing::Compact,
        text: Text::Bold,
        text_size: TextSize::Small,
        number_color: NumberColor::Reading,
        track: Track::Outlined,
        graph_style: GraphStyle::Line,
        graph_width: GraphWidth::Wide,
        graph_time: GraphTime::FiveMinutes,
        refresh: Refresh::Second,
        ..Choice::default()
    };
    choice.step(Reading::Network, Move::Left);
    let network = choice.of_mut(Reading::Network);
    network.toggle(Form::Number);
    network.paint = Paint::Fixed(0x0a_0b0c);
    network.figure = Figure::Total;

    let kept = choice.kept();

    assert_eq!(Choice::of_kept(&kept), choice);
}

#[test]
fn a_form_stands_in_its_place_whichever_was_chosen_first() {
    let mut memory = ReadingChoice::new(Reading::Memory);

    memory.toggle(Form::Graph);
    memory.toggle(Form::Bar);

    assert_eq!(memory.forms(), [Form::Bar, Form::Graph]);
}

#[test]
fn a_form_chosen_again_goes() {
    let mut memory = ReadingChoice::new(Reading::Memory);

    memory.toggle(Form::Bar);
    memory.toggle(Form::Bar);

    assert_eq!(memory.forms(), []);
}

#[test]
fn only_the_processor_has_a_bar_for_each_core() {
    let takes = |reading: &Reading| reading.forms().any(|form| form == Form::Cores);

    let taking: Vec<_> = Reading::ALL.iter().copied().filter(takes).collect();

    assert_eq!(taking, [Reading::Processor]);
}

#[test]
fn a_reading_without_an_end_takes_no_bar() {
    let mut fans = ReadingChoice::new(Reading::Fans);

    fans.toggle(Form::Bar);

    assert_eq!(fans.forms(), []);
}

mod a_step {
    use super::*;

    /// The first three readings after `reading` went `way`.
    fn stepped(reading: Reading, way: Move) -> Vec<Reading> {
        let mut choice = Choice::default();
        choice.step(reading, way);
        let readings = choice.readings().iter();
        readings.take(3).map(|one| one.reading).collect()
    }

    #[test]
    fn to_the_left_changes_places_with_the_one_before() {
        assert_eq!(
            stepped(Reading::Memory, Move::Left),
            [Reading::Memory, Reading::Processor, Reading::Graphics]
        );
    }

    #[test]
    fn to_the_right_changes_places_with_the_one_after() {
        assert_eq!(
            stepped(Reading::Processor, Move::Right),
            [Reading::Memory, Reading::Processor, Reading::Graphics]
        );
    }

    #[test]
    fn past_the_first_changes_nothing() {
        assert_eq!(
            stepped(Reading::Processor, Move::Left),
            [Reading::Processor, Reading::Memory, Reading::Graphics]
        );
    }

    #[test]
    fn past_the_last_changes_nothing() {
        let mut choice = Choice::default();

        choice.step(Reading::Battery, Move::Right);

        assert_eq!(choice, Choice::default());
        assert!(!choice.moves(Reading::Battery, Move::Right));
    }
}

mod when_another_build_saved_it {
    use super::*;

    #[test]
    fn what_this_one_does_not_have_stays_as_usual() {
        let kept = json!({"names": "emoji", "spacing": "compact"});

        let choice = Choice::of_kept(&kept);

        assert_eq!(choice.names, Names::default());
        assert_eq!(choice.spacing, Spacing::Compact);
    }

    #[test]
    fn a_reading_this_one_does_not_have_is_left_out() {
        let kept = json!({"readings": [
            {"reading": "weather", "shows": ["number"]},
            {"reading": "power", "shows": ["number"]},
        ]});

        assert_eq!(
            shows(&Choice::of_kept(&kept)),
            [(Reading::Power, vec![Form::Number])]
        );
    }

    #[test]
    fn a_reading_it_did_not_have_shows_nothing_and_stands_last() {
        let kept = json!({"readings": [{"reading": "battery", "shows": ["bar"]}]});

        let choice = Choice::of_kept(&kept);

        assert_eq!(shows(&choice), [(Reading::Battery, vec![Form::Bar])]);
        assert_eq!(choice.readings().len(), Reading::ALL.len());
    }

    #[test]
    fn what_a_reading_cannot_look_like_stays_as_usual() {
        let kept = json!({"readings": [
            {"reading": "fans", "shows": ["ring", "number"], "paint": "apps", "figure": "watts"},
        ]});

        let choice = Choice::of_kept(&kept);

        let fans = choice.of(Reading::Fans);
        assert_eq!(fans.forms(), [Form::Number]);
        assert_eq!(fans.paint, Paint::Ink);
        assert_eq!(fans.figure, Figure::Speed);
    }

    #[test]
    fn a_reading_named_twice_shows_once() {
        let kept = json!({"readings": [
            {"reading": "disk", "shows": ["number"]},
            {"reading": "disk", "shows": ["graph"]},
        ]});

        assert_eq!(
            shows(&Choice::of_kept(&kept)),
            [(Reading::Disk, vec![Form::Number])]
        );
    }
}

mod a_paint {
    use super::*;

    fn read(text: &str) -> Result<Paint, String> {
        Paint::try_from(text.to_owned())
    }

    #[test]
    fn of_the_users_own_reads_back_its_six_digits() {
        assert_eq!(read("#0a0b0c"), Ok(Paint::Fixed(0x000a_0b0c)));
    }

    #[test]
    fn of_too_few_digits_is_refused() {
        assert!(read("#abc").is_err());
    }

    #[test]
    fn of_no_known_word_is_refused() {
        assert!(read("rainbow").is_err());
    }
}
