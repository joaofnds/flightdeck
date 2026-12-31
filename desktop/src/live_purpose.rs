//! What a program is for, in words a person would use. macOS's own programs and the tools people
//! build software with run under names that tell most readers nothing. Each phrase was written by
//! hand, since macOS's manual has no page for half of its programs and says little of many others.
use recording_files::apps::KeyKind;
use recording_files::read::OwnerProcess;

use crate::live_projection::{AppKeyed, app_known};
use crate::live_simple::capitalized;

#[path = "live_purpose_view.rs"]
pub(crate) mod view;

/// Where the Apps macOS brings along are.
const SYSTEM_FOLDER: &[u8] = b"/System/";
/// The folder a reader takes an App to be in.
const APPS_FOLDER: &str = "/Applications";
/// Where macOS keeps the folder of each person who uses the Mac, and one they share.
const PEOPLE_FOLDER: &str = "/Users/";
const PEOPLE_SHARED: &str = "Shared";
/// How the programs that show web pages end their name where a browser brings its own copy.
const COPY_ENDING: &str = ".Development";

/// What a program does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Purpose {
    does: &'static str,
    of_macos: bool,
}

/// What the program of `app` is for, none of one this app does not know.
pub(crate) fn purpose((kind, key): &AppKeyed) -> Option<Purpose> {
    match kind {
        KeyKind::Executable => executable_purpose(key),
        KeyKind::Bundle if key.starts_with(SYSTEM_FOLDER) => {
            let name = key
                .rsplit(|byte| *byte == b'/')
                .next()?
                .strip_suffix(b".app")?;
            of_macos(&MACOS_APPS, std::str::from_utf8(name).ok()?)
        }
        KeyKind::Process => executable_purpose(OwnerProcess::of(*kind, key)?.executable_name),
        KeyKind::Bundle | KeyKind::Ungrouped | KeyKind::Started => None,
    }
}

/// Where the App `app` is, since two may share a name. It says nothing of one macOS brought along
/// or in the folder of Apps, nor of a program outside any App, whose folder nothing recorded.
pub(crate) fn place((kind, key): &AppKeyed) -> Option<String> {
    if *kind != KeyKind::Bundle || key.starts_with(SYSTEM_FOLDER) {
        return None;
    }
    let mut path = String::with_capacity(key.len());
    model::byte_display::append(&mut path, key);
    let (folder, _) = path.rsplit_once('/')?;
    if folder == APPS_FOLDER {
        return None;
    }
    let person = folder
        .strip_prefix(PEOPLE_FOLDER)
        .and_then(|folder| folder.split_once('/'))
        .filter(|(person, _)| *person != PEOPLE_SHARED);
    Some(match person {
        Some((_, own)) => format!("In ~/{own}."),
        None => format!("In {folder}."),
    })
}

fn executable_purpose(key: &[u8]) -> Option<Purpose> {
    let (_, name) = app_known((KeyKind::Executable, key));
    let name = std::str::from_utf8(&name).ok()?;
    let name = name.strip_suffix(COPY_ENDING).unwrap_or(name);
    of_macos(&MACOS, name).or_else(|| {
        let does = named(&TOOLS, name).or_else(|| named(&TOOLS, unversioned(name)))?;
        Some(Purpose {
            does,
            of_macos: false,
        })
    })
}

fn of_macos(known: &[(&str, &'static str)], name: &str) -> Option<Purpose> {
    named(known, name).map(|does| Purpose {
        does,
        of_macos: true,
    })
}

fn named(known: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    let place = known.binary_search_by_key(&name, |(name, _)| name).ok()?;
    Some(known[place].1)
}

/// `name` without the version some tools end theirs with, as `python3.15` and `emacs-31.1` do.
fn unversioned(name: &str) -> &str {
    name.trim_end_matches(|end: char| end.is_ascii_digit() || end == '.' || end == '-')
}

impl Purpose {
    /// What to say of a program just named.
    pub(crate) fn sentence(self) -> String {
        let does = self.does;
        if self.of_macos {
            format!("It is the part of macOS that {does}.")
        } else {
            format!("It {does}.")
        }
    }

    /// The same under the program's name.
    pub(crate) fn words(self) -> String {
        let does = self.does;
        if self.of_macos {
            format!("The part of macOS that {does}.")
        } else {
            format!("{}.", capitalized(does))
        }
    }
}

/// The programs of macOS that belong to no App, by name.
const MACOS: [(&str, &str); 195] = [
    (
        "AMPDeviceDiscoveryAgent",
        "finds the iPhones and iPads you connect",
    ),
    ("AMPLibraryAgent", "keeps the libraries of Music and TV"),
    (
        "ANECompilerService",
        "prepares models for the chip's Neural Engine",
    ),
    ("AppleCentauriAlpha", "runs the Wi-Fi chip"),
    ("AppleCentauriBeta", "runs the Bluetooth chip"),
    ("AppleSpell", "checks your spelling as you type"),
    ("BTLEServer", "talks to small Bluetooth devices"),
    (
        "BackgroundShortcutRunner",
        "runs your shortcuts in the background",
    ),
    (
        "BiomeAgent",
        "keeps a record of activity that features such as Siri learn from",
    ),
    (
        "CommCenter",
        "makes and takes phone calls through your iPhone",
    ),
    (
        "ContextStoreAgent",
        "keeps track of what you are doing, for its suggestions",
    ),
    (
        "ContinuityCaptureAgent",
        "lets an iPhone be the Mac's camera",
    ),
    (
        "CursorUIViewService",
        "shows signs beside the text cursor, such as Caps Lock",
    ),
    ("IMDPersistenceAgent", "keeps the conversations of Messages"),
    ("ImageIOXPCService", "opens pictures for other apps"),
    (
        "MTLCompilerService",
        "prepares what apps draw for the graphics chip",
    ),
    ("PerfPowerServices", "keeps records of power use and speed"),
    ("QuickLookUIService", "shows previews of files"),
    ("ReportCrash", "writes a report when a program crashes"),
    (
        "ReportCrashService",
        "writes a report when a program crashes",
    ),
    ("SafariBookmarksSyncAgent", "syncs Safari's bookmarks"),
    ("ScreenTimeAgent", "keeps Screen Time's record and limits"),
    ("SidecarRelay", "lets an iPad be a second screen"),
    ("SiriAUSP", "speaks with Siri's voices"),
    ("SubmitDiagInfo", "sends diagnostic reports to Apple"),
    (
        "TGOnDeviceInferenceProviderService",
        "runs the models of Apple Intelligence on this Mac",
    ),
    ("UVCAssistant", "runs USB cameras"),
    (
        "UserEventAgent",
        "watches for events that other parts of it act on",
    ),
    ("VTDecoderXPCService", "decodes video as apps play it"),
    (
        "VTEncoderXPCService",
        "encodes video, as in calls and screen recordings",
    ),
    (
        "WallpaperImageExtension",
        "shows the picture on your desktop",
    ),
    ("WindowServer", "draws every window"),
    (
        "WirelessRadioManagerd",
        "keeps Wi-Fi and Bluetooth out of each other's way",
    ),
    ("XProtectBridgeService", "looks for known malware"),
    ("XprotectService", "looks for known malware"),
    (
        "accountsd",
        "keeps the accounts you added in System Settings",
    ),
    ("airportd", "manages Wi-Fi"),
    ("akd", "signs you in to your Apple Account"),
    ("amfid", "checks a program's signature before it runs"),
    (
        "amsengagementd",
        "brings the messages and offers of Apple's services",
    ),
    ("analyticsd", "collects diagnostics and usage data"),
    ("aned", "runs models on the chip's Neural Engine"),
    ("apfsd", "looks after the disk's volumes"),
    (
        "appstoreagent",
        "installs and updates apps from the App Store",
    ),
    ("apsd", "receives push notifications"),
    ("assistantd", "runs Siri"),
    ("audioaccessoryd", "works with AirPods and other headphones"),
    ("audiomxd", "picks the device that plays sound"),
    ("authd", "checks who may act as an administrator"),
    ("avconferenced", "carries the video and sound of calls"),
    (
        "backgroundtaskmanagementd",
        "keeps track of login items and background tasks",
    ),
    ("backupd", "makes Time Machine's backups"),
    ("backupd-helper", "starts Time Machine's backups"),
    (
        "biomed",
        "keeps a record of activity that features such as Siri learn from",
    ),
    (
        "biomesyncd",
        "syncs the record of activity that features such as Siri learn from",
    ),
    ("bird", "syncs iCloud Drive"),
    ("bluetoothd", "manages Bluetooth"),
    ("calaccessd", "gives apps your calendars"),
    ("callservicesd", "handles phone and FaceTime calls"),
    ("cfprefsd", "reads and saves the settings of apps"),
    ("chronod", "keeps widgets up to date"),
    (
        "clocksyncd",
        "keeps the clocks of connected devices together",
    ),
    ("cloudd", "syncs what apps keep in iCloud"),
    ("com.apple.AppleSunriseBluetooth", "runs the Bluetooth chip"),
    ("com.apple.AppleSunriseWLAN", "runs the Wi-Fi chip"),
    (
        "com.apple.AppleUserHIDDrivers",
        "runs the keyboard, the mouse and the trackpad",
    ),
    (
        "com.apple.CodeSigningHelper",
        "checks the signatures of running programs",
    ),
    ("com.apple.DriverKit-AppleBCMWLAN", "runs the Wi-Fi chip"),
    ("com.apple.Safari.History", "keeps Safari's history"),
    (
        "com.apple.Safari.SafeBrowsing.Service",
        "warns Safari of harmful websites",
    ),
    (
        "com.apple.WebKit.GPU",
        "draws web pages in Safari and other apps",
    ),
    (
        "com.apple.WebKit.Networking",
        "loads web pages in Safari and other apps",
    ),
    (
        "com.apple.WebKit.WebContent",
        "runs web pages in Safari and other apps",
    ),
    (
        "com.apple.WebKit.WebContent.EnhancedSecurity",
        "runs web pages with extra protection in Safari and other apps",
    ),
    (
        "com.apple.appkit.xpc.openAndSavePanelService",
        "shows the windows in which you open and save files",
    ),
    ("com.apple.geod", "gets maps and places for apps"),
    (
        "com.apple.photos.ImageConversionService",
        "turns photos into a format other apps can open",
    ),
    (
        "com.apple.quicklook.ThumbnailsAgent",
        "makes the small pictures that stand for files",
    ),
    ("configd", "keeps the network's and the Mac's settings"),
    ("contactsd", "gives apps your contacts"),
    ("containermanagerd", "keeps the files of each app apart"),
    (
        "contextstored",
        "keeps track of what you are doing, for its suggestions",
    ),
    ("coreaudiod", "plays and records sound"),
    ("coreauthd", "asks for Touch ID or your password"),
    (
        "corebrightnessd",
        "sets the screen's brightness and runs Night Shift",
    ),
    (
        "coreduetd",
        "learns how you use the Mac, for its suggestions",
    ),
    (
        "coreservicesd",
        "does basic work for apps, such as finding files",
    ),
    ("corespeechd", "listens for Siri"),
    ("corespeechd_system", "listens for Siri"),
    ("corespotlightd", "adds what apps hold to Spotlight's index"),
    ("coresymbolicationd", "names the code in crash reports"),
    ("ctkd", "reads smart cards"),
    ("dasd", "decides when background work runs"),
    ("dataaccessd", "syncs calendars and contacts"),
    ("deleted", "frees disk space when it runs low"),
    (
        "diagnosticd",
        "passes log messages on as programs write them",
    ),
    (
        "diagnostics_agent",
        "collects diagnostics and usage data for Apple",
    ),
    ("diskarbitrationd", "connects and ejects disks"),
    ("diskimages-helper", "opens disk images"),
    ("distnoted", "passes notices between programs"),
    ("donotdisturbd", "runs Focus and Do Not Disturb"),
    (
        "duetexpertd",
        "makes suggestions, such as which app to open",
    ),
    ("fairplayd", "plays media protected from copying"),
    ("fileproviderd", "syncs files with cloud storage"),
    ("findmydeviced", "runs Find My"),
    ("fontd", "gives apps their fonts"),
    ("fseventsd", "tells programs when files change"),
    ("gamepolicyd", "makes room for the game you play"),
    (
        "generativeexperiencesd",
        "sums up and writes text with Apple Intelligence",
    ),
    ("hdiejectd", "ejects disk images"),
    ("hidd", "reads the keyboard, the mouse and the trackpad"),
    ("homed", "runs Home and its accessories"),
    ("homeenergyd", "keeps track of your home's energy for Home"),
    ("hybridsearchd", "searches this Mac for its own features"),
    ("iconservicesagent", "makes the icons of files and apps"),
    ("imagent", "receives your messages"),
    (
        "intelligenceflowd",
        "handles what apps ask of Apple Intelligence",
    ),
    (
        "kernel_task",
        "runs the hardware and shares it among programs",
    ),
    ("kernelmanagerd", "loads drivers"),
    ("launchd", "starts all other programs"),
    ("launchservicesd", "keeps track of the apps that run"),
    ("linkd", "lets Siri and Shortcuts work with apps"),
    ("liveactivitiesd", "shows Live Activities"),
    ("locationd", "finds out where the Mac is"),
    ("logd", "keeps the log of all programs"),
    ("logd_helper", "keeps the log of all programs"),
    ("lsd", "knows which app opens which file"),
    (
        "mDNSResponder",
        "looks up the addresses of websites and devices",
    ),
    ("mdbulkimport", "reads files for Spotlight's index"),
    ("mds", "keeps Spotlight's index"),
    ("mds_stores", "keeps Spotlight's index"),
    ("mdworker", "reads files for Spotlight's index"),
    ("mdworker_shared", "reads files for Spotlight's index"),
    (
        "mediaanalysisd",
        "recognizes what is in your photos and videos",
    ),
    ("mediaremoted", "knows what is playing and pauses it"),
    ("milod", "works out which part of a building the Mac is in"),
    ("mobileassetd", "downloads its extra parts, such as voices"),
    ("modelcatalogd", "keeps the models of Apple Intelligence"),
    ("modelmanagerd", "manages the models of Apple Intelligence"),
    ("nearbyd", "senses how near your other devices are"),
    ("nesessionmanager", "manages VPNs and network filters"),
    ("netbiosd", "finds Windows computers on the network"),
    ("newsd", "gets the stories of News"),
    ("notifyd", "passes notices between programs"),
    (
        "nsattributedstringagent",
        "turns web pages into text for other apps",
    ),
    (
        "nsurlsessiond",
        "downloads and uploads for apps in the background",
    ),
    (
        "opendirectoryd",
        "looks up user accounts and checks passwords",
    ),
    ("passd", "keeps Apple Pay and Wallet"),
    ("pboard", "holds what you copy until you paste it"),
    ("photoanalysisd", "recognizes what is in your photos"),
    ("photolibraryd", "keeps your photo library"),
    ("pkd", "keeps track of apps' extensions"),
    ("powerd", "manages sleep and energy settings"),
    ("rapportd", "connects this Mac with your other devices"),
    ("remindd", "keeps your reminders"),
    ("replayd", "records the screen for apps"),
    ("routined", "learns the places you go to"),
    (
        "runningboardd",
        "decides which apps may work in the background",
    ),
    ("screencaptureui", "takes pictures of the screen"),
    ("searchpartyd", "helps find lost devices with Find My"),
    (
        "searchpartyuseragent",
        "helps find lost devices with Find My",
    ),
    ("secd", "keeps your passwords and keys"),
    ("securityd", "keeps your passwords and keys"),
    (
        "sharedfilelistd",
        "keeps the lists of recent files and of Finder's sidebar",
    ),
    ("sharingd", "runs AirDrop and Handoff"),
    ("siriactionsd", "runs and syncs your shortcuts"),
    ("siriinferenced", "works out what Siri may suggest"),
    ("socketfilterfw", "runs the firewall"),
    ("softwareupdated", "looks for updates and installs them"),
    ("speechmaintenanced", "keeps speech recognition up to date"),
    ("spindump", "records what programs do when one hangs"),
    ("spotlightknowledged", "works for Spotlight's search"),
    (
        "spotlightknowledged.updater",
        "works for Spotlight's search",
    ),
    ("storagekitd", "manages disks"),
    ("studentd", "connects the Mac to a class in Classroom"),
    (
        "suggestd",
        "finds events and contacts in your mail and messages",
    ),
    ("symptomsd", "watches how well the network works"),
    ("syncdefaultsd", "syncs apps' settings through iCloud"),
    ("sysextd", "manages the system extensions of your apps"),
    ("sysmond", "reads what programs use, for Activity Monitor"),
    ("syspolicyd", "checks new programs before they run"),
    ("systemstats", "keeps records of power use"),
    ("tccd", "asks before an app uses your camera or your files"),
    ("textunderstandingd", "works out what your documents say"),
    ("thermalmonitord", "watches the Mac's temperature"),
    ("timed", "sets the clock"),
    ("triald", "tries out settings for Apple"),
    ("trustd", "checks the certificates of websites and programs"),
    ("universalaccessd", "runs the accessibility features"),
    ("usbaudiod", "runs USB sound devices"),
    ("usernoted", "delivers notifications"),
    ("weatherd", "gets the weather"),
    ("webinspectord", "lets developers inspect web pages"),
    (
        "wifip2pd",
        "connects to near devices over Wi-Fi, as for AirDrop",
    ),
    ("xprotectd", "looks for known malware"),
];

/// The Apps macOS brings along that a reader never opened, by the name of their bundle.
const MACOS_APPS: [(&str, &str); 22] = [
    (
        "AirPlay Receiver",
        "shows what other devices send with AirPlay",
    ),
    ("AirPlayUIAgent", "shows AirPlay's messages"),
    (
        "ControlCenter",
        "shows Control Center and its icons in the menu bar",
    ),
    (
        "CoreServicesUIAgent",
        "asks before you open what you downloaded",
    ),
    ("Dock", "shows the Dock and Mission Control"),
    ("Finder", "shows your files and the desktop"),
    ("MenuBarAgent", "shows the menu bar"),
    ("NotificationCenter", "shows notifications and widgets"),
    ("Siri", "shows Siri"),
    ("Spotlight", "shows the search window"),
    ("SystemUIServer", "shows parts of the menu bar"),
    ("TextInputMenuAgent", "shows the menu of keyboards"),
    ("TextInputSwitcher", "shows the list of keyboards"),
    (
        "UniversalControl",
        "shares the keyboard and mouse with your other devices",
    ),
    (
        "UserNotificationCenter",
        "shows alerts of programs without a window",
    ),
    ("WallpaperAgent", "shows the desktop's picture"),
    ("WiFiAgent", "shows Wi-Fi's messages"),
    ("WindowManager", "arranges windows and runs Stage Manager"),
    (
        "identityservicesd",
        "connects your devices for Messages and FaceTime",
    ),
    ("imagent", "receives your messages"),
    ("loginwindow", "logs you in and out"),
    ("screencaptureui", "takes pictures of the screen"),
];

/// The tools people build software with and run servers with, by name.
const TOOLS: [(&str, &str); 107] = [
    (
        "Core Audio Driver (ARK.driver)",
        "passes sound to the apps of Rogue Amoeba",
    ),
    (
        "agent-browser-darwin-arm64",
        "drives a web browser for coding assistants",
    ),
    ("arkaudiod", "captures sound for the apps of Rogue Amoeba"),
    (
        "bash",
        "runs the commands typed in a terminal and in scripts",
    ),
    ("biome", "checks and tidies JavaScript"),
    ("bsdtar", "packs and unpacks files"),
    ("bun", "runs programs written in JavaScript"),
    ("caddy", "serves websites"),
    ("cargo", "builds programs written in Rust"),
    (
        "cargo-clippy",
        "looks for mistakes in programs written in Rust",
    ),
    ("cargo-nextest", "tests programs written in Rust"),
    ("cat", "reads files"),
    ("cc", "builds programs written in C"),
    ("chrome-headless-shell", "runs web pages without a window"),
    ("clang", "builds programs written in C and its relatives"),
    ("claude", "writes software with Anthropic's Claude"),
    (
        "clippy-driver",
        "looks for mistakes in programs written in Rust",
    ),
    ("cloudflared", "connects this Mac to Cloudflare's network"),
    ("cmake", "prepares the build of a program"),
    ("codesign", "signs programs"),
    ("codex", "writes software with OpenAI's models"),
    ("cp", "copies files"),
    ("curl", "downloads and uploads over the network"),
    ("dartaotruntime", "runs programs written in Dart"),
    ("dartvm", "runs programs written in Dart"),
    ("deno", "runs programs written in JavaScript"),
    ("determinate-nixd", "installs software with Nix"),
    ("diff", "compares files"),
    ("ditto", "copies files"),
    ("dockerd", "runs containers"),
    ("du", "adds up the space files take"),
    ("emacs", "edits text"),
    ("esbuild", "bundles JavaScript for websites"),
    ("ffmpeg", "converts video and sound"),
    ("find", "looks for files"),
    (
        "fish",
        "runs the commands typed in a terminal and in scripts",
    ),
    ("fly", "runs apps on Fly.io"),
    ("flyctl", "runs apps on Fly.io"),
    ("fzf", "picks from a list as you type"),
    ("gh", "works with GitHub"),
    ("git", "keeps the history of a project's files"),
    (
        "git-remote-http",
        "exchanges a project's history with a server",
    ),
    (
        "git-remote-https",
        "exchanges a project's history with a server",
    ),
    ("gitleaks", "looks for passwords left in a project"),
    ("go", "builds programs written in Go"),
    (
        "golangci-lint",
        "looks for mistakes in programs written in Go",
    ),
    ("gopls", "helps editors with programs written in Go"),
    ("gpg-agent", "holds the keys that sign and encrypt"),
    ("grep", "looks for text in files"),
    (
        "io.tailscale.ipn.macsys.network-extension",
        "carries the traffic of Tailscale's private network",
    ),
    ("java", "runs programs written in Java"),
    ("jq", "picks data out of JSON"),
    ("just", "runs a project's commands"),
    ("ld", "joins the built parts of a program"),
    ("ls", "lists files"),
    ("lsof", "lists the files programs have open"),
    ("magick", "converts pictures"),
    ("make", "runs a project's build"),
    ("mise", "installs developer tools"),
    ("mongod", "runs a MongoDB database"),
    ("mysqld", "runs a MySQL database"),
    ("nettop", "lists the network traffic of programs"),
    ("nginx", "serves websites"),
    ("ninja", "runs a project's build"),
    ("nix", "installs software with Nix"),
    ("nix-daemon", "installs software with Nix"),
    ("node", "runs programs written in JavaScript"),
    ("nvim", "edits text"),
    (
        "otelcol-contrib",
        "collects readings and logs for OpenTelemetry",
    ),
    ("perl", "runs programs written in Perl"),
    ("php", "runs programs written in PHP"),
    ("postgres", "runs a PostgreSQL database"),
    ("ps", "lists the programs that run"),
    ("python", "runs programs written in Python"),
    ("rclone", "copies files to and from cloud storage"),
    ("redis-server", "runs a Redis database"),
    ("restic", "makes backups"),
    ("rg", "looks for text in files"),
    ("rm", "deletes files"),
    ("rsync", "copies files that changed"),
    ("ruby", "runs programs written in Ruby"),
    (
        "rust-analyzer",
        "helps editors with programs written in Rust",
    ),
    ("rust-objcopy", "copies and strips built programs"),
    ("rustc", "compiles programs written in Rust"),
    ("rustdoc", "makes the manual of programs written in Rust"),
    ("rustfmt", "tidies programs written in Rust"),
    ("rustup", "installs Rust"),
    ("sample", "records what a program is doing"),
    ("sed", "changes text by a rule"),
    ("sh", "runs the commands typed in a terminal and in scripts"),
    ("sips", "converts pictures"),
    (
        "sourcekit-lsp",
        "helps editors with programs written in Swift",
    ),
    ("sqlite3", "reads and changes SQLite databases"),
    ("ssh", "connects to another computer"),
    ("ssh-agent", "holds the keys that open other computers"),
    ("sshd", "lets other computers connect to this Mac"),
    ("starship", "draws the prompt of a terminal"),
    ("swift-frontend", "compiles programs written in Swift"),
    ("tar", "packs and unpacks files"),
    ("tmux", "keeps terminals open in the background"),
    ("top", "lists what programs use"),
    ("tsc", "checks programs written in TypeScript"),
    ("uv", "installs Python and its packages"),
    ("vim", "edits text"),
    ("wget", "downloads files"),
    ("xcodebuild", "builds apps with Xcode"),
    (
        "zsh",
        "runs the commands typed in a terminal and in scripts",
    ),
];

#[cfg(test)]
#[path = "live_purpose_tests.rs"]
mod tests;
