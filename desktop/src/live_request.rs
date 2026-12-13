//! What a page asks to show, its route, second, App and process group, and the keys and
//! identities that name an App or a reading.

use serde_json::Value;

/// The most Apps a page of Apps lists, every App one second of the Store holds.
pub(crate) const PAGE_APPS_MAX: usize = viewer::store::APPS_PER_SECOND_MAX;
// Match the recording format's maximum captured program path length.
pub(crate) const APP_KEY_BYTES_MAX: usize = 4095;
const _: () = assert!(APP_KEY_BYTES_MAX > 0);

/// What the page shows: its route, the second it holds or none while it follows the newest,
/// the App the Apps page shows, and the process group it narrows that App to.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub route: String,
    pub second: Option<u64>,
    pub app: Option<AppKey>,
    pub executable: Option<String>,
}

impl Request {
    /// The request of page `route` following the newest second, of no App.
    pub fn of_route(route: String) -> Self {
        Self {
            route,
            second: None,
            app: None,
            executable: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppKey {
    pub kind: String,
    pub bytes_hex: String,
}

/// The lowercase hexadecimal text of an App key's bytes.
pub fn app_key_bytes_hex(bytes: &[u8]) -> String {
    let mut bytes_hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            bytes_hex.push(char::from(b"0123456789abcdef"[usize::from(nibble)]));
        }
    }

    bytes_hex
}

pub fn app_key_from_json(app: &Value) -> Result<AppKey, String> {
    let kind = app["key"]["kind"]
        .as_str()
        .ok_or("App key kind unavailable")?;
    if !matches!(kind, "bundle" | "executable") {
        return Err("Invalid App key kind".into());
    }

    let bytes_hex = app["key"]["bytes_hex"]
        .as_str()
        .ok_or("App key bytes unavailable")?;
    if bytes_hex.len() > APP_KEY_BYTES_MAX * 2 {
        return Err("App key exceeds the captured path bound".into());
    }

    if !bytes_hex.len().is_multiple_of(2) {
        return Err("App key has an incomplete byte".into());
    }

    if !bytes_hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("App key has invalid hexadecimal bytes".into());
    }

    Ok(AppKey {
        kind: kind.into(),
        bytes_hex: bytes_hex.to_ascii_lowercase(),
    })
}

pub(crate) fn app_key_bytes(text: &str) -> Result<Vec<u8>, String> {
    if text.len() > APP_KEY_BYTES_MAX * 2 {
        return Err("Live App key exceeds the byte bound".to_owned());
    }
    if !text.len().is_multiple_of(2) {
        return Err("Live App key has an incomplete hexadecimal byte".to_owned());
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().as_chunks::<2>().0 {
        let high = char::from(pair[0]).to_digit(16);
        let low = char::from(pair[1]).to_digit(16);
        match (high, low) {
            (Some(high), Some(low)) => {
                bytes.push(u8::try_from(high * 16 + low).map_err(|error| error.to_string())?);
            }
            _ => return Err("Live App key contains a non-hexadecimal byte".to_owned()),
        }
    }

    Ok(bytes)
}

/// The run and boot `value` names, which an identity of a reading of the files names too, though
/// it names no publication.
pub(crate) fn identity_run_boot(value: &Value) -> Result<(String, String), String> {
    let stamp = match value.get("stamp") {
        Some(stamp) => stamp,
        None => value,
    };

    Ok((
        identity_text(&stamp["run"])?,
        identity_text(&stamp["boot"])?,
    ))
}

pub(crate) fn identity_publication(value: &Value) -> Result<u64, String> {
    let stamp = match value.get("stamp") {
        Some(stamp) => stamp,
        None => value,
    };

    match &stamp["publication"] {
        Value::String(text) => text.parse::<u64>().map_err(|error| error.to_string()),
        value => value
            .as_u64()
            .ok_or_else(|| "Missing observation publication".to_owned()),
    }
}

fn identity_text(value: &Value) -> Result<String, String> {
    if let Some(text) = value.as_str() {
        if text.len() == 32 {
            if text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Ok(text.to_ascii_lowercase());
            }
        }
        return Err("Invalid observation identity".to_owned());
    }
    let parts = value
        .as_array()
        .ok_or_else(|| "Missing observation identity".to_owned())?;
    if parts.len() != 2 {
        return Err("Invalid observation identity words".to_owned());
    }
    let first = identity_word(&parts[0])?;
    let second = identity_word(&parts[1])?;

    Ok(format!("{first:016x}{second:016x}"))
}

fn identity_word(value: &Value) -> Result<u64, String> {
    match value {
        Value::String(text) => text.parse::<u64>().map_err(|error| error.to_string()),
        value => value
            .as_u64()
            .ok_or_else(|| "Invalid observation identity word".to_owned()),
    }
}

#[cfg(test)]
#[path = "live_app_key_tests.rs"]
pub(crate) mod app_key_tests;
