//! The pages of the live window, which the charts' projection reads too, so it holds no gpui.

/// Every page, by its route and its title.
pub const ROUTES: [(&str, &str); 7] = [
    ("simple", "Simple"),
    ("everything", "Everything"),
    ("apps-dashboard", "Apps"),
    ("memory-dashboard", "Memory"),
    ("disk-dashboard", "Disk and network"),
    ("power-dashboard", "Heat and power"),
    ("repeats-dashboard", "Keeps coming back"),
];
