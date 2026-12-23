//! What a page asks to show, its route and second, and how a report writes an App's key.

/// What the page shows: its route and the second it holds, none while it follows the newest.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub route: String,
    pub second: Option<u64>,
}

impl Request {
    /// The request of page `route` following the newest second.
    pub fn of_route(route: String) -> Self {
        Self {
            route,
            second: None,
        }
    }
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
