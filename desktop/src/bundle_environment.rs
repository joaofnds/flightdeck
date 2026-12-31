/// The variable `desktop/Info.plist` has Launch Services set for every launch of the bundle, which
/// an app started from outside a bundle would miss. Without it what a tool measures of the app is
/// not what the shipped app takes.
pub(super) const BUNDLE_ENVIRONMENT: (&str, &str) = ("MallocSpaceEfficient", "1");
