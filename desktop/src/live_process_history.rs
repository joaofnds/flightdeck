//! The process group charts of the Apps page: the ids of their panels, and the process group a
//! page names by its executable's name.

pub const PANEL_PREFIX: &str = "live-process-group-";
pub const DISK_PANEL: &str = "live-process-group-disk";

/// Why the process group `filter` names has no history of its own, none where it may.
pub fn filter_reason(filter: Option<&str>) -> Option<&'static str> {
    match filter {
        Some("hex:") => Some("Empty executable names have no captured named history"),
        Some("unavailable") => Some("Executable identity unavailable; named history unavailable"),
        _ => None,
    }
}

/// The bytes of the executable name `filter` names, none where it names an empty or unavailable
/// one.
pub fn name_bytes(filter: &str) -> Result<Option<Vec<u8>>, String> {
    if filter == "unavailable" {
        return Ok(None);
    }

    let text = filter
        .strip_prefix("hex:")
        .ok_or("Invalid executable filter")?;
    let bytes = crate::live_request::app_key_bytes(text)?;
    if bytes.is_empty() {
        return Ok(None);
    }

    Ok(Some(bytes))
}
