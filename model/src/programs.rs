//! The App a program belongs to.

/// A program as the run's dictionary holds it: the executable's name, and the path of the
/// outermost `.app` bundle it runs from, if it runs from one.
#[derive(Clone, Copy)]
pub struct Program<'bytes> {
    pub executable_name: &'bytes [u8],
    pub app_path: Option<&'bytes [u8]>,
}

impl<'bytes> Program<'bytes> {
    /// The App the program belongs to: its bundle, or its executable's name outside one.
    #[must_use]
    pub fn key(self) -> AppKey<'bytes> {
        match self.app_path {
            Some(path) => AppKey::Bundle(path),
            None => AppKey::Executable(self.executable_name),
        }
    }
}

/// What tells one App from another: bundles before executables, each by its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AppKey<'bytes> {
    Bundle(&'bytes [u8]),
    Executable(&'bytes [u8]),
}

impl<'bytes> AppKey<'bytes> {
    /// The bundle's path or the executable's name.
    #[must_use]
    pub fn bytes(self) -> &'bytes [u8] {
        match self {
            Self::Bundle(bytes) | Self::Executable(bytes) => bytes,
        }
    }

    /// The App's name: its bundle's file name, the path's last part, or its executable's name.
    #[must_use]
    pub fn name(self) -> &'bytes [u8] {
        match self {
            Self::Bundle(path) => path
                .rsplit(|byte| *byte == b'/')
                .next()
                .unwrap_or_else(|| unreachable!("a split yields at least one part")),
            Self::Executable(name) => name,
        }
    }
}

#[cfg(test)]
mod tests;
