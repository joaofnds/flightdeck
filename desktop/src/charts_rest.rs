//! What a stack's whole leaves once its owners are taken from it, which is a layer of its own.
//! Owners can pass the whole in one second and fall short of it in the next, as they do of the
//! Mac's power, which the SMC reads a second or two after the work. What each second leaves then
//! adds up to more than all of them leave, so what a span leaves is told from the means of its
//! lines, never from its seconds.
use super::Panel;

/// What a whole of `whole` leaves once its owners' `owners` are taken from it.
pub(crate) fn rest_of(whole: f32, owners: f32) -> f32 {
    (whole - owners).max(0.0)
}

/// The mean of line `line` of `panel` over some seconds, of each line of which `own` gives the mean
/// of its own readings. The layers of a stack then add up to its whole wherever its owners do not
/// pass it.
pub(super) fn rest_mean(
    (panel, line): (&Panel, usize),
    own: impl Fn(usize) -> Option<f32>,
) -> Option<f32> {
    let mean = own(line)?;
    if panel.rest_layer() != Some(line) {
        return Some(mean);
    }
    let owners = (0..line).filter_map(&own).sum();
    Some(rest_of(own(line + 1)?, owners))
}

impl Panel {
    /// The layer of what the whole leaves, none on a chart without one. The layers of the owners
    /// and of all the others lie under it, and the line after it is the whole's.
    pub(crate) fn rest_layer(&self) -> Option<usize> {
        let rest = self.board.owners.count + 1;
        let (whole, under) = self.lines.split_last()?;
        (whole.stack == Some(false) && under.len() == rest + 1).then_some(rest)
    }
}

#[cfg(test)]
#[path = "charts_rest_tests.rs"]
mod tests;
