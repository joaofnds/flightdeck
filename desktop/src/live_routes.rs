//! The pages of the live window, which the charts' projection reads too, so it holds no gpui.

/// Every page, by its route and the title the sidebar gives it.
pub const ROUTES: [(&str, &str); 13] = [
    ("simple", "Simple"),
    ("everything", "Everything"),
    ("overview", "Overview"),
    ("cpu", "CPU & Processes"),
    ("apps", "Apps"),
    ("memory", "Memory"),
    ("gpu", "GPU"),
    ("storage", "Storage"),
    ("energy", "Energy"),
    ("network", "Network"),
    ("battery", "Battery"),
    ("computer", "Computer"),
    ("self", "Self-monitoring"),
];
