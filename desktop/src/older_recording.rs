//! Only the default launch retires the prior recording. Walk it off the UI thread.
use std::time::Duration;

use collector::clock::Timebase;
pub(super) use collector::recording::Upgrade as Expiry;
use collector::recording::retention_reading;

#[cfg(test)]
#[path = "older_recording_tests.rs"]
mod tests;

/// Stop after a failure so damaged metadata reports once per launch.
pub(super) fn expiry_keep(mut expiry: Expiry, cx: &gpui::App) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            loop {
                let check = Timebase::read()
                    .and_then(retention_reading)
                    .and_then(|now| expiry.check(&now));
                match check {
                    Ok(false) => executor.timer(Duration::from_mins(1)).await,
                    Ok(true) => return,
                    Err(error) => {
                        eprintln!("Stopped cleanup of the prior recording. {error}");
                        return;
                    }
                }
            }
        })
        .detach();
}
