//! A room a reader decodes files in, sized for the largest file the format allows.

/// Taken when a read first needs it and given back when the read ends. A window keeps its readers
/// for as long as it is open and most of their reads decode no sealed file, so a room kept from
/// one read to the next holds the largest file it ever took in the app's footprint.
pub(super) struct Room<T> {
    take: fn() -> T,
    held: Option<T>,
}

impl<T> Room<T> {
    pub(super) const fn new(take: fn() -> T) -> Self {
        Self { take, held: None }
    }

    pub(super) fn taken(&mut self) -> &mut T {
        self.held.get_or_insert_with(self.take)
    }

    pub(super) fn give_back(&mut self) {
        self.held = None;
    }
}
