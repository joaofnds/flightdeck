//! What the menu bar's item shows: each reading's name, bar, ring, number and graph, from the left.
//! macOS draws the whole of a menu bar button again where its picture or its text changes, which
//! costs ten times what a change of a layer does. So each part is a layer that changes alone.
use std::cell::RefCell;
use std::collections::BTreeMap;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSColor, NSImageScaling, NSImageView, NSView};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_quartz_core::{CAMediaTimingFunction, CATransaction, kCAMediaTimingFunctionEaseOut};

use super::core_bars::CoreBars;
use super::gauge::{Gauge, Shape};
use super::ink_of;
use super::letters::{Words, symbol};
use super::plot_view::{PlotView, PlotViews};
use crate::live_plot::stage::{color, transaction};
use crate::menu_bar_choice::{Choice, Form, NumberColor, Reading};
use crate::menu_bar_layout::{
    HEIGHT, Layout, Part, Piece, SYMBOL_ALONE, SYMBOL_ALONE_HEIGHT, SYMBOL_HEIGHT, number_size,
};
use crate::menu_bar_paint::{AppShare, Ink, slices};
use crate::menu_bar_showing::Showing;

/// How long a bar takes to its next reading.
const GLIDE_SECONDS: f64 = 0.35;

/// What the item shows of the readings now.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Shown {
    pub showings: Vec<Showing>,
    /// What each App has of the readings the user wants by App.
    pub apps: BTreeMap<Reading, Vec<AppShare>>,
}

pub(super) struct Strip {
    choice: Choice,
    shown: Shown,
    drawn: Vec<Drawn>,
}

/// A part of the item on its layers.
enum Drawn {
    Letters(Vec<Words>),
    Symbol(Retained<NSImageView>),
    Gauge(Reading, Gauge),
    Cores(Reading, CoreBars),
    Number(Reading, Vec<Words>),
    Graph(Reading, Retained<PlotView>),
}

define_class!(
    // SAFETY: NSView asks nothing of a subclass that draws nothing, and StripView does not
    // implement Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckMenuBarStrip"]
    #[ivars = RefCell<Strip>]
    pub(super) struct StripView;

    impl StripView {
        /// The menu bar turns light or dark with the wallpaper behind it.
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            self.ink();
        }

        /// The item moved to a screen with other pixels.
        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            self.scale();
        }

        /// Leaves every click to the button under it.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl StripView {
    /// An empty one in `button`, which shows no reading yet.
    pub(super) fn new(
        main_thread: MainThreadMarker,
        button: &NSView,
        choice: &Choice,
    ) -> Retained<Self> {
        let strip = Strip {
            choice: choice.clone(),
            shown: Shown::default(),
            drawn: Vec::new(),
        };
        let this = Self::alloc(main_thread).set_ivars(RefCell::new(strip));
        let foot = (button.bounds().size.height - HEIGHT) / 2.0;
        let frame = CGRect::new(CGPoint::new(0.0, foot), CGSize::new(0.0, HEIGHT));
        // SAFETY: This is NSView's designated initializer, on the main thread.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        this.setWantsLayer(true);
        button.addSubview(&this);
        this
    }

    /// Puts the parts of `layout` in the place of those it has, and gives what each of its graphs
    /// is drawn on, none for one that stays as large as it was. That one only moves, so it goes on
    /// where it was.
    pub(super) fn arrange(&self, choice: &Choice, layout: &Layout) -> PlotViews {
        self.setFrameSize(CGSize::new(layout.width, HEIGHT));
        let mut strip = self.ivars().borrow_mut();
        strip.choice = choice.clone();
        let mut plots = BTreeMap::new();
        for drawn in strip.drawn.drain(..) {
            if let Drawn::Graph(reading, plot) = drawn {
                plots.insert(reading, plot);
            } else {
                transaction(|| drawn.remove());
            }
        }
        plots.retain(|reading, plot| {
            let part = Part::Form(*reading, Form::Graph);
            let mut pieces = layout.pieces.iter();
            let stays =
                pieces.any(|piece| piece.part == part && frame(piece).size == plot.frame().size);
            if !stays {
                plot.removeFromSuperview();
            }
            stays
        });

        let mut graphs = Vec::new();
        for piece in &layout.pieces {
            if let Part::Form(reading, Form::Graph) = piece.part
                && let Some(plot) = plots.remove(&reading)
            {
                plot.setFrameOrigin(frame(piece).origin);
                graphs.push((reading, None));
                strip.drawn.push(Drawn::Graph(reading, plot));
                continue;
            }
            match transaction(|| self.draw(piece, choice)) {
                Ok(part) => {
                    if let Drawn::Graph(reading, plot) = &part {
                        graphs.push((*reading, Some(plot.clone())));
                    }
                    strip.drawn.push(part);
                }
                // The rest of the item still shows what it can.
                Err(error) => eprintln!("menu bar item: {error}"),
            }
        }
        drop(strip);
        self.scale();
        self.ink();
        graphs
    }

    fn draw(&self, piece: &Piece, choice: &Choice) -> Result<Drawn, String> {
        let parent = &*self.layer().ok_or("it has no layer")?;
        let room = frame(piece);
        Ok(match piece.part {
            Part::Letters(reading) => {
                Drawn::Letters(Words::letters(parent, room, reading.letters()))
            }
            Part::Symbol(reading) => {
                Drawn::Symbol(self.symbol(reading.symbol(), SYMBOL_HEIGHT, room)?)
            }
            Part::SymbolAlone => {
                Drawn::Symbol(self.symbol(SYMBOL_ALONE, SYMBOL_ALONE_HEIGHT, room)?)
            }
            Part::Form(reading, Form::Bar) => {
                Drawn::Gauge(reading, Gauge::new(parent, Shape::Bar, room))
            }
            Part::Form(reading, Form::Ring) => {
                Drawn::Gauge(reading, Gauge::new(parent, Shape::Ring, room))
            }
            Part::Form(reading, Form::Cores) => Drawn::Cores(reading, CoreBars::new(parent, room)),
            Part::Form(reading, Form::Number) => {
                let rows = choice.of(reading).figure.lines();
                let look = (number_size(rows, choice.text_size), choice.text);
                let lines = (0..rows).map(|row| Words::number(parent, room, (row, rows), look));
                Drawn::Number(reading, lines.collect())
            }
            Part::Form(reading, Form::Graph) => {
                Drawn::Graph(reading, PlotView::new(self.mtm(), self, room)?)
            }
        })
    }

    fn symbol(
        &self,
        name: &str,
        height: f64,
        room: CGRect,
    ) -> Result<Retained<NSImageView>, String> {
        let image = symbol(name, height).ok_or_else(|| format!("macOS has no symbol {name}"))?;
        let view = NSImageView::imageViewWithImage(&image, self.mtm());
        view.setImageScaling(NSImageScaling::ScaleNone);
        view.setFrame(room);
        self.addSubview(&view);
        Ok(view)
    }

    /// Shows `shown`, and has each bar glide to its reading where the user wants motion.
    pub(super) fn show(&self, shown: Shown, glides: bool) {
        let mut strip = self.ivars().borrow_mut();
        if strip.shown == shown {
            return;
        }
        strip.shown = shown;
        if !glides {
            transaction(|| strip.show(ink_of(self)));
            return;
        }

        CATransaction::begin();
        CATransaction::setAnimationDuration(GLIDE_SECONDS);
        // SAFETY: QuartzCore exports the name for the life of the process.
        let pace = unsafe { kCAMediaTimingFunctionEaseOut };
        CATransaction::setAnimationTimingFunction(Some(&CAMediaTimingFunction::functionWithName(
            pace,
        )));
        strip.show(ink_of(self));
        CATransaction::commit();
    }

    /// Draws all of it again in what the menu bar writes in now.
    fn ink(&self) {
        // macOS asks for it while the item is still being put together.
        let Ok(mut strip) = self.ivars().try_borrow_mut() else {
            return;
        };
        let ink = ink_of(self);
        transaction(|| {
            strip.ink(ink);
            strip.show(ink);
        });
    }

    fn scale(&self) {
        let Ok(strip) = self.ivars().try_borrow() else {
            return;
        };
        let scale = self
            .window()
            .map_or(2.0, |window| window.backingScaleFactor());
        transaction(|| strip.scale(scale));
    }
}

/// Where `piece` stands in the strip.
fn frame(piece: &Piece) -> CGRect {
    CGRect::new(
        CGPoint::new(piece.left, 0.0),
        CGSize::new(piece.width, HEIGHT),
    )
}

impl Strip {
    fn show(&mut self, ink: Ink) {
        let Self {
            choice,
            shown,
            drawn,
        } = self;
        for drawn in drawn {
            let (Drawn::Gauge(reading, _) | Drawn::Cores(reading, _) | Drawn::Number(reading, _)) =
                drawn
            else {
                continue;
            };
            let mut showings = shown.showings.iter();
            let Some(showing) = showings.find(|showing| showing.reading == *reading) else {
                continue;
            };
            let paint = choice.of(*reading).paint;
            // Neither a core nor a number is any one App's.
            let whole = ink.paint(paint, showing.level).unwrap_or(ink.color());
            match drawn {
                Drawn::Gauge(reading, gauge) => {
                    let apps = shown.apps.get(reading).map(Vec::as_slice);
                    gauge.fill(&slices(showing, paint, ink, apps));
                    gauge.track(choice.track, ink, showing.share.is_none());
                }
                Drawn::Cores(_, cores) => {
                    cores.fill(&showing.cores, whole);
                    cores.track(choice.track, ink);
                }
                Drawn::Number(_, lines) => {
                    let paint = match choice.number_color {
                        NumberColor::MenuBar => ink.color(),
                        NumberColor::Reading => whole,
                    };
                    for (line, text) in lines.iter_mut().zip(&showing.number) {
                        line.ink(paint);
                        line.say(text);
                    }
                }
                Drawn::Letters(_) | Drawn::Symbol(_) | Drawn::Graph(..) => {}
            }
        }
    }

    /// Gives all that does not go by a reading the menu bar's own ink.
    fn ink(&mut self, ink: Ink) {
        for drawn in &mut self.drawn {
            match drawn {
                Drawn::Letters(lines) => {
                    for line in lines {
                        line.ink(ink.color());
                    }
                }
                Drawn::Symbol(view) => {
                    let paint = NSColor::colorWithCGColor(&color(ink.color()));
                    view.setContentTintColor(paint.as_deref());
                }
                Drawn::Graph(_, plot) => plot.track(self.choice.track, ink),
                Drawn::Gauge(..) | Drawn::Cores(..) | Drawn::Number(..) => {}
            }
        }
    }

    fn scale(&self, scale: CGFloat) {
        for drawn in &self.drawn {
            match drawn {
                Drawn::Letters(lines) | Drawn::Number(_, lines) => {
                    for line in lines {
                        line.scale(scale);
                    }
                }
                Drawn::Gauge(_, gauge) => gauge.scale(scale),
                Drawn::Cores(_, cores) => cores.scale(scale),
                Drawn::Symbol(_) | Drawn::Graph(..) => {}
            }
        }
    }
}

impl Drawn {
    fn remove(self) {
        match self {
            Self::Letters(lines) | Self::Number(_, lines) => {
                for line in lines {
                    line.remove();
                }
            }
            Self::Symbol(view) => view.removeFromSuperview(),
            Self::Gauge(_, gauge) => gauge.remove(),
            Self::Cores(_, cores) => cores.remove(),
            Self::Graph(_, plot) => plot.removeFromSuperview(),
        }
    }
}
