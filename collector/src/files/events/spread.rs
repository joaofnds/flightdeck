//! When the pages of a burst are due, so that no second pays for a whole burst.

/// The ticks at which the pages of one burst are saved, an equal part at each. They start at the
/// tick after the burst's own, whose sample takes as much to save as such a part. The pages of one
/// tick are saved in a row, since each then finds the processor's caches warm, which takes a third
/// off what it costs.
pub(crate) const BURST_TICKS: usize = 5;

/// How many pages the ticks make due. Each burst counts by itself, so bursts that follow each
/// other closely add up to one burst's pages a tick at most, and none waits longer for another.
#[derive(Default)]
pub(super) struct Spread {
    /// The pages due now.
    due: usize,
    /// Those that each of the next ticks makes due, the next first.
    next: [usize; BURST_TICKS],
}

impl Spread {
    /// Notes a tick, whose own burst takes `pages`.
    pub(super) fn tick(&mut self, pages: usize) {
        self.due += self.next[0];
        self.next.rotate_left(1);
        self.next[BURST_TICKS - 1] = 0;
        for (index, part) in self.next.iter_mut().enumerate() {
            *part += until(index + 1, pages) - until(index, pages);
        }
    }

    pub(super) fn is_due(&self) -> bool {
        self.due > 0
    }

    /// Takes the page to be saved next, which one saved early takes from the tick it was due at.
    pub(super) fn take(&mut self) {
        let parts = std::iter::once(&mut self.due).chain(&mut self.next);
        let Some(part) = parts.into_iter().find(|part| **part > 0) else {
            unreachable!("every page of a burst was counted at its tick");
        };
        *part -= 1;
    }
}

/// How many of a burst's `pages` are due by the end of its first `ticks` ticks.
fn until(ticks: usize, pages: usize) -> usize {
    assert!(ticks <= BURST_TICKS);
    (ticks * pages).div_ceil(BURST_TICKS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pages due at each tick once every page due is saved, where `bursts` gives the pages of
    /// each tick's burst.
    fn saved(bursts: &[usize]) -> Vec<usize> {
        let mut spread = Spread::default();
        bursts
            .iter()
            .map(|&pages| {
                spread.tick(pages);
                let due = spread.due;
                (0..due).for_each(|_| spread.take());
                assert!(!spread.is_due());
                due
            })
            .collect()
    }

    #[test]
    fn each_of_the_five_ticks_after_a_burst_saves_an_equal_part() {
        // Goal: no tick saves more than a part, rounded up, and the burst's own tick saves none.
        // Method: save a burst whose pages five does not divide.
        assert_eq!(saved(&[12, 0, 0, 0, 0, 0, 0]), [0, 3, 2, 3, 2, 2, 0]);
    }

    #[test]
    fn a_burst_right_after_another_is_spread_over_its_own_five_ticks() {
        // Goal: a burst that waited behind another is not saved in one go once its turn comes.
        // Method: save two bursts one tick apart, then one at every tick.
        assert_eq!(saved(&[10, 10, 0, 0, 0, 0, 0]), [0, 2, 4, 4, 4, 4, 2]);
        assert_eq!(saved(&[10; 8]), [0, 2, 4, 6, 8, 10, 10, 10]);
    }

    #[test]
    fn a_page_saved_early_is_not_due_again() {
        // Goal: a burst saved in one go leaves the next one its own spread.
        // Method: take a whole burst at its own tick, then note another.
        let mut spread = Spread::default();
        spread.tick(10);
        (0..10).for_each(|_| spread.take());

        spread.tick(10);

        assert!(!spread.is_due());
        assert_eq!(spread.next, [2; BURST_TICKS]);
    }
}
