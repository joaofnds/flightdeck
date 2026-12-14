mod files_run;
mod stop;

use collector::diagnostics;

fn main() {
    diagnostics::install();
    recording_files::lifecycle::report_unlock_errors(|error| {
        diagnostics::error(format_args!(
            "collector: releasing the recording lock: {error}"
        ));
    });
    if let Err(error) = files_run::told_output_prepare() {
        diagnostics::error(format_args!(
            "collector: preparing the app's lines: {error}"
        ));
    }
    files_run::tell(&[collector::files::told::PROTOCOL]);
    let options =
        collector::arguments("collector").and_then(|arguments| files_run::options(&arguments));
    let status = match options {
        Err(usage) => {
            diagnostics::error(format_args!("{usage}"));
            files_run::tell(&[&files_run::stopped_text(&usage)]);
            2
        }
        Ok(options) => match files_run::run(&options) {
            Ok(()) => 0,
            Err(error) => {
                diagnostics::error(format_args!("collector: {error}"));
                files_run::tell(&[&files_run::stopped_line(&error)]);
                1
            }
        },
    };
    diagnostics::exit(status);
}
