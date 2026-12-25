//! The controls the window shows, read from the accessibility tree the window gives a screen
//! reader, so a control is listed and pressed with no name of it kept here. The app reads its own
//! tree, which macOS lets a process do with no permission.
use gpui::{App, Bounds, Entity, Pixels, Window, point, px, size};
use num_traits::ToPrimitive;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel};
use objc2_app_kit::NSView;
use objc2_foundation::{NSArray, NSRect, NSString};
use serde_json::{Value, json};

use super::word;
use crate::live_dashboard::LiveDashboard;

/// The nodes one reading of the tree takes at most, which bounds its walk.
const NODES_MAX: usize = 65_536;

/// Something the window shows and names to a screen reader.
struct Control {
    node: Retained<AnyObject>,
    name: String,
    role: String,
    id: Option<String>,
    /// The text of what it reads, `1` or `0` where it is on or off.
    value: Option<String>,
    focused: bool,
    bounds: Bounds<Pixels>,
    pressable: bool,
}

impl Control {
    fn report(&self, place: usize) -> Value {
        json!({
            "place": place,
            "name": self.name,
            "role": self.role,
            "id": self.id,
            "value": self.value,
            "focused": self.focused,
            "pressable": self.pressable,
            "x": f32::from(self.bounds.origin.x),
            "y": f32::from(self.bounds.origin.y),
            "width": f32::from(self.bounds.size.width),
            "height": f32::from(self.bounds.size.height),
        })
    }
}

/// Answers every control the window shows, or those whose name holds the words after `controls`,
/// in the order a screen reader meets them.
pub(super) fn report(
    line: &str,
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let wanted = named(line, "controls").to_lowercase();
    let controls = controls(dashboard, window, cx)?;

    let numbered = controls.iter().enumerate();
    let listed = numbered.filter(|(_, control)| control.name.to_lowercase().contains(&wanted));
    Ok(listed
        .map(|(place, control)| control.report(place))
        .collect())
}

/// Presses the control the words after `press` name, or the one at the place `#PLACE` gives in
/// what `controls` lists, with the pointer, as the user does.
pub(super) fn press(
    line: &str,
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let name = named(line, "press");
    if name.is_empty() {
        return Err("press needs a control's name".into());
    }

    let controls = controls(dashboard, window, cx)?;
    let control = &controls[pressed(&controls, &name)?];
    let viewport = Bounds::new(point(px(0.0), px(0.0)), window.viewport_size());
    let center = control.bounds.center();
    if !viewport.contains(&center) {
        return Err(format!("{name:?} stands outside the window; scroll to it"));
    }

    Ok(super::click(center, 1, window, cx))
}

/// The place in `controls` of the one `name` asks to press.
fn pressed(controls: &[Control], name: &str) -> Result<usize, String> {
    let pressable = |place: &usize| controls[*place].pressable;
    if let Some(place) = name.strip_prefix('#') {
        let place = place.parse().ok();
        let place = place.filter(|place| *place < controls.len());
        return place.filter(pressable).ok_or_else(|| {
            format!("the window shows no control to press at {name}; controls lists them")
        });
    }

    let places = (0..controls.len()).filter(|place| controls[*place].name == name);
    let places: Vec<_> = places.filter(pressable).collect();
    match places.as_slice() {
        [] => Err(format!(
            "the window shows no control named {name:?}; controls lists them"
        )),
        [place] => Ok(*place),
        _ => Err(format!(
            "the window shows {} controls named {name:?}, at {places:?}; press one as #PLACE",
            places.len()
        )),
    }
}

/// Performs a screen reader's increment or decrement on the first control whose name starts with
/// the words after the action.
pub(super) fn step(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let increment = match word(words, 1)? {
        "increment" => true,
        "decrement" => false,
        other => return Err(format!("unknown accessibility action {other:?}")),
    };
    let name = words.get(2..).unwrap_or(&[]).join(" ");
    if name.is_empty() {
        return Err("accessibility needs a title".into());
    }

    let controls = controls(dashboard, window, cx)?;
    let mut controls = controls.iter();
    let Some(control) = controls.find(|control| control.name.starts_with(&name)) else {
        return Ok(json!({"found": false}));
    };
    let node = &*control.node;
    // SAFETY: AccessKit's nodes answer both methods, which take nothing and return a BOOL.
    let performed: bool = if increment {
        unsafe { msg_send![node, accessibilityPerformIncrement] }
    } else {
        unsafe { msg_send![node, accessibilityPerformDecrement] }
    };
    Ok(json!({"found": true, "performed": performed}))
}

/// What `line` says after its command's word, with one space between words.
fn named(line: &str, command: &str) -> String {
    let rest = line.trim().strip_prefix(command).unwrap_or("");
    spaced(rest)
}

fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reads the window's tree. The first reading of a window turns the tree on, and GPUI fills it
/// as it draws the frame after.
fn controls(
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Vec<Control>, String> {
    let view = crate::live_plot::stage::window_view(window)?;
    let shown = view.window().ok_or("the window has no view")?;
    // The tree hangs from the view macOS puts in the window, which holds GPUI's own.
    let root = shown.contentView().ok_or("the window has no content")?;
    children(&root)?;
    super::draw(dashboard, window, cx);

    let mut pending = children(&root)?;
    pending.reverse();
    let mut controls = Vec::new();
    for _ in 0..NODES_MAX {
        let Some(node) = pending.pop() else {
            return Ok(controls);
        };
        let mut below = children(&node)?;
        below.reverse();
        pending.append(&mut below);
        controls.push(control(node, &view)?);
    }
    Err(format!("the window shows more than {NODES_MAX} controls"))
}

fn control(node: Retained<AnyObject>, view: &NSView) -> Result<Control, String> {
    let press = sel!(accessibilityPerformPress);
    // SAFETY: the nodes are AccessKit's, which answer each of these as the NSAccessibility
    // protocol declares it. Every NSObject answers description.
    let (name, role, id, value, focused, pressable, frame) = unsafe {
        let name: Option<Retained<NSString>> = msg_send![&*node, accessibilityTitle];
        let role: Option<Retained<NSString>> = msg_send![&*node, accessibilityRole];
        let id: Option<Retained<NSString>> = msg_send![&*node, accessibilityIdentifier];
        let value: Option<Retained<AnyObject>> = msg_send![&*node, accessibilityValue];
        let value: Option<Retained<NSString>> = value.map(|value| msg_send![&*value, description]);
        let focused: bool = msg_send![&*node, isAccessibilityFocused];
        let pressable: bool = msg_send![&*node, isAccessibilitySelectorAllowed: press];
        let frame: NSRect = msg_send![&*node, accessibilityFrame];
        (name, role, id, value, focused, pressable, frame)
    };
    let text = |text: Option<Retained<NSString>>| text.map(|text| text.to_string());
    let role = text(role).unwrap_or_default();
    let role = role.trim_start_matches("AX").to_owned();

    Ok(Control {
        node,
        name: spaced(&text(name).unwrap_or_default()),
        // A press gives a text field the keyboard, which its node does not call a press.
        pressable: pressable || role == "TextField",
        role,
        id: text(id),
        value: text(value),
        focused,
        bounds: bounds(frame, view)?,
    })
}

/// Where `frame`, which macOS gives from the screen's bottom left, stands from the window's top
/// left.
fn bounds(frame: NSRect, view: &NSView) -> Result<Bounds<Pixels>, String> {
    let window = view.window().ok_or("the window has no view")?;
    let frame = view.convertRect_fromView(window.convertRectFromScreen(frame), None);
    let top = if view.isFlipped() {
        frame.origin.y
    } else {
        view.bounds().size.height - frame.origin.y - frame.size.height
    };

    Ok(Bounds::new(
        point(pixels(frame.origin.x), pixels(top)),
        size(pixels(frame.size.width), pixels(frame.size.height)),
    ))
}

fn pixels(points: f64) -> Pixels {
    let Some(points) = points.to_f32() else {
        unreachable!("every f64 rounds to an f32");
    };
    px(points)
}

/// What stands under `node` in the tree.
fn children(node: &AnyObject) -> Result<Vec<Retained<AnyObject>>, String> {
    // SAFETY: the window's view and AccessKit's nodes answer accessibilityChildren, which returns
    // an NSArray or nil.
    let children: Option<Retained<NSArray<AnyObject>>> =
        unsafe { msg_send![node, accessibilityChildren] };
    let children = children
        .map(|children| children.to_vec())
        .unwrap_or_default();
    if children.len() > NODES_MAX {
        return Err(format!("the window shows more than {NODES_MAX} controls"));
    }

    Ok(children)
}
