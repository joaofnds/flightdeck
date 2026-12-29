//! An App as an owner of what another App started of it.
use super::RankedOwner;
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};

/// An App and the App that started it, which are one where it did its own work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerStarted<'key> {
    pub starter: (KeyKind, &'key [u8]),
    pub app: (KeyKind, &'key [u8]),
}

/// The bytes of a key before the starter's: both kinds, and how long the starter's key is.
const HEAD_BYTES: usize = 1 + 1 + 4;

/// The key of what App `starter` started of App `app`, neither of which is a process.
pub(super) fn started_key(starter: (KeyKind, &[u8]), app: (KeyKind, &[u8])) -> (KeyKind, Vec<u8>) {
    let length = HEAD_BYTES
        .strict_add(starter.1.len())
        .strict_add(app.1.len());
    let mut key = Vec::with_capacity(length);
    key.extend([starter.0.code(), app.0.code()]);
    key.extend(u32_from_usize(starter.1.len()).to_be_bytes());
    assert_eq!(key.len(), HEAD_BYTES);
    key.extend(starter.1);
    key.extend(app.1);
    (KeyKind::Started, key)
}

impl<'key> OwnerStarted<'key> {
    /// The App an owner's key names with what started it, none where it names no such pair.
    #[must_use]
    pub fn of(kind: KeyKind, key: &'key [u8]) -> Option<Self> {
        if kind != KeyKind::Started {
            return None;
        }
        let (head, keys) = key.split_at(HEAD_BYTES);
        let (&[starter_code, app_code, ..], Some(length)) = (head, head.last_chunk()) else {
            unreachable!("the kinds begin the head and the length ends it");
        };
        let (Some(starter), Some(app)) = (
            KeyKind::from_code(starter_code),
            KeyKind::from_code(app_code),
        ) else {
            unreachable!("the key was made of two Apps");
        };
        let (starter_key, app_key) = keys.split_at(usize_from_u32(u32::from_be_bytes(*length)));
        Some(Self {
            starter: (starter, starter_key),
            app: (app, app_key),
        })
    }
}

impl RankedOwner {
    /// The App this owner is with what started it, as `OwnerStarted::of` reads its key.
    #[must_use]
    pub fn started(&self) -> Option<OwnerStarted<'_>> {
        OwnerStarted::of(self.kind, &self.key)
    }
}
