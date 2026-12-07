//! Checks rules that rustfmt and clippy cannot, from `docs/coding-style.md` and `AGENTS.md`,
//! and limits of its own on lines, functions and discarded values, as `TigerBeetle`'s
//! `test "tidy"` does. It is only a test, run by `cargo test`.
#![cfg(test)]

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str;

const COLUMNS_MAX: usize = 100;
const FUNCTION_LINES_MAX: usize = 70;
/// The Polars entry points that read Parquet or run SQL, which only the engine may call, since it
/// admits and checks the bytes first, and the module of Polars' Parquet readers, whose internal
/// deserializer decodes a column with no admission. Each is split so this file does not name it
/// whole.
const ENGINE_READS: [&str; 5] = [
    concat!("scan", "_parquet"),
    concat!("Parquet", "Reader"),
    concat!("parquet::", "read"),
    concat!("Scan", "Sources::"),
    concat!("SQL", "Context"),
];
/// The Parquet crate, whose readers sit under several paths and in grouped imports, so the rule
/// refuses any path into it outside the engine but its writer's.
const PARQUET_CRATE: &str = concat!("polars", "_parquet");
const PARQUET_WRITE: &str = concat!("polars", "_parquet::write");
/// The reads of saved bytes persistence makes with no CRC to check them against, each written where
/// the caller decides it, so a new one changes this number: fourteen of the original files a
/// crashed persister left, which no seal recorded; four of the batches a recovery writes itself,
/// read back before a seal records them; one for every synced file a fresh seal reads before it
/// records their CRCs, which a resumed seal checks against those it recorded; and three in test
/// code inside the files counted (the ordinary metric oracle, `from_reader_budgeted` and
/// `file_input`'s tests).
const UNCHECKED_READS: usize = 22;
const UNCHECKED_READ: &str = concat!("FileCRC::", "attempt(");
/// The calls that start a process, which the `recording_files` library makes only in its
/// binaries, its disk image and its builder process, since its tests drop a recording and open it
/// again, and a child holds the dropped recording's lock until its exec.
const RECORDING_FILES_PROCESS_STARTS: [&str; 3] = ["Command::new(", "posix_spawn(", "fork("];

#[test]
fn repository_is_tidy() {
    // Goal: every file git tracks meets the rules below.
    // Method: list the files with git, apply each rule to each, and report every finding at
    // once, so one run shows all that a change has to fix.
    let root = repository_root();
    let paths = repository_paths(&root);
    assert!(paths.iter().any(|path| path == "Cargo.toml"));

    let mut findings = Vec::new();
    for path in &paths {
        match fs::read(root.join(path)) {
            Ok(bytes) => findings.extend(file_findings(path, &bytes)),
            // A file deleted in the working tree stays in the index until the deletion is
            // staged.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => panic!("cannot read {path}: {error}"),
        }
    }

    assert!(findings.is_empty(), "\n{}\n", findings.join("\n"));
}

#[test]
fn release_profile_traps_overflow_and_aborts_on_a_panic() {
    // Goal: the release build people use traps overflow and aborts on a panic.
    // Method: read the `[profile.release]` table of the workspace manifest.
    let text = read_text(&repository_root().join("Cargo.toml"));

    let settings = profile_settings(&text, "[profile.release]");

    assert!(settings.contains(&"overflow-checks = true"), "{settings:?}");
    assert!(settings.contains(&"panic = \"abort\""), "{settings:?}");
}

#[test]
fn the_root_workspace_builds_no_debug_info() {
    // Goal: no build of the root workspace makes debug info, since on macOS rustc keeps a
    // build's object files for it, under new names at every build, and deletes none.
    // Method: read every profile table of the workspace manifest.
    let text = read_text(&repository_root().join("Cargo.toml"));

    assert_builds_no_debug_info(&text);
}

#[test]
fn the_desktop_workspace_builds_no_debug_info() {
    // Goal: no build of the desktop workspace makes debug info, for the same reason.
    // Method: read every profile table of its manifest.
    let text = read_text(&repository_root().join("desktop/Cargo.toml"));

    assert_builds_no_debug_info(&text);
}

#[test]
fn a_profile_that_turns_debug_info_on_is_found() {
    // Goal: the debug info check sees a package's override and another profile, not only dev,
    // and passes over a setting of another name or outside the profiles.
    // Method: read the debug settings of a manifest with each.
    let text = "[profile.dev]\ndebug = false\ndebug-assertions = true\n\n\
        [profile.dev.package.viewer]\ndebug = true\n\n[profile.test]\ndebug = 1\n\n\
        [features]\ndebug = []\n";

    let settings = profile_debug_settings(text);

    assert_eq!(settings, ["debug = false", "debug = true", "debug = 1"]);
}

#[test]
fn dependencies_from_outside_the_workspace_have_a_recorded_case() {
    // Goal: the workspace depends on a crate from outside it only with a case recorded under
    // the dependency decision in docs/recording-research.md.
    // Method: read the workspace's packages from the members the workspace manifest lists, the
    // direct dependencies from Cargo.lock, and the cases from the research doc's section of
    // them.
    let root = repository_root();
    let lockfile = read_text(&root.join("Cargo.lock"));
    let research = read_text(&root.join("docs/recording-research.md"));
    let workspace = read_text(&root.join("Cargo.toml"));
    let manifests: Vec<String> = workspace_members(&workspace)
        .into_iter()
        .map(|member| read_text(&root.join(member).join("Cargo.toml")))
        .collect();
    let members: Vec<&str> = manifests
        .iter()
        .map(|manifest| package_name(manifest))
        .collect();
    assert!(members.contains(&"tidy"), "{members:?}");

    let findings = dependency_findings(&Dependencies {
        lockfile: &lockfile,
        members: &members,
        research: &research,
    });

    assert!(findings.is_empty(), "\n{}\n", findings.join("\n"));
}

/// Lists the lines of the `[profile.release]` table in a manifest, trimmed, up to the next
/// table.
fn assert_builds_no_debug_info(text: &str) {
    let dev = profile_settings(text, "[profile.dev]");
    let debug = profile_debug_settings(text);

    assert!(dev.contains(&"debug = false"), "{dev:?}");
    assert!(
        debug.iter().all(|setting| *setting == "debug = false"),
        "{debug:?}"
    );
}

/// The lines of the table of `text` whose header is `header`.
fn profile_settings<'text>(text: &'text str, header: &str) -> Vec<&'text str> {
    let mut settings = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let setting = line.trim();
        if setting.starts_with('[') {
            inside = setting == header;
        } else {
            if inside {
                settings.push(setting);
            }
        }
    }
    settings
}

/// The `debug` settings in every profile table of `text`, a package's override included.
fn profile_debug_settings(text: &str) -> Vec<&str> {
    let mut settings = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let setting = line.trim();
        if setting.starts_with('[') {
            inside = setting.starts_with("[profile.");
        } else {
            if inside && setting.split('=').next().map(str::trim) == Some("debug") {
                settings.push(setting);
            }
        }
    }
    settings
}

fn read_text(path: &Path) -> String {
    match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => panic!("cannot read {}: {error}", path.display()),
    }
}

fn repository_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    match manifest.parent() {
        Some(root) => root.to_path_buf(),
        None => panic!("{} has no parent", manifest.display()),
    }
}

/// Lists the files git tracks, relative to `root`. It leaves out untracked files, since what
/// each clone ignores depends on its own global ignore file, and CI checks a clean clone.
fn repository_paths(root: &Path) -> Vec<String> {
    let output = Command::new("git")
        .args(["ls-files", "-z", "--cached"])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => panic!("cannot run git ls-files: {error}"),
    };
    assert!(
        output.status.success(),
        "git ls-files: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let mut paths = Vec::new();
    for name in output.stdout.split(|&byte| byte == 0) {
        if !name.is_empty() {
            match str::from_utf8(name) {
                Ok(path) => paths.push(path.to_owned()),
                Err(error) => panic!("a path git lists is not UTF-8: {error}"),
            }
        }
    }
    paths
}

/// Applies every rule to one file and returns its findings, each led by the file's path.
fn file_findings(path: &str, bytes: &[u8]) -> Vec<String> {
    let mut findings = Vec::new();
    if script(path, bytes) {
        findings.push(format!("{path}: a script, which belongs in a Rust binary"));
    }
    if toolchain_file(path) {
        findings.push(format!(
            "{path}: a toolchain file, which makes rustup install a toolchain on every clone"
        ));
    }

    let extension = Path::new(path).extension().and_then(OsStr::to_str);
    if matches!(extension, Some("rs" | "toml")) {
        match str::from_utf8(bytes) {
            Ok(text) => {
                for number in long_lines(text) {
                    findings.push(format!("{path}:{number}: over {COLUMNS_MAX} columns"));
                }
                if extension == Some("rs") {
                    for number in engine_reads(path, text) {
                        findings.push(format!(
                            "{path}:{number}: reads Parquet or runs SQL outside the engine"
                        ));
                    }
                    for number in recording_files_process_starts(path, text) {
                        findings.push(format!(
                            "{path}:{number}: starts a process beside the recording_files tests"
                        ));
                    }
                    for number in discards(text) {
                        findings.push(format!("{path}:{number}: discards a value"));
                    }
                    for number in long_functions(text) {
                        findings.push(format!(
                            "{path}:{number}: function over {FUNCTION_LINES_MAX} lines"
                        ));
                    }
                }
            }
            Err(error) => findings.push(format!("{path}: not UTF-8, {error}")),
        }
    }
    findings
}

#[test]
fn file_findings_applies_every_rule_to_rust_source() {
    // Goal: Rust source is held to the column, discard and function rules, each finding led
    // by the path and the line.
    // Method: a function one line past the limit, then a long comment and a discard.
    let text = file_findings_text();

    let findings = file_findings("collector/src/main.rs", text.as_bytes());

    assert_eq!(
        findings,
        [
            "collector/src/main.rs:72: over 100 columns",
            "collector/src/main.rs:73: discards a value",
            "collector/src/main.rs:1: function over 70 lines",
        ]
    );
}

#[test]
fn file_findings_applies_only_the_column_rule_to_toml() {
    // Goal: a TOML file is held to the column rule and to no rule about Rust code.
    // Method: the Rust source of the test above under a TOML name.
    let text = file_findings_text();

    let findings = file_findings("Cargo.toml", text.as_bytes());

    assert_eq!(findings, ["Cargo.toml:72: over 100 columns"]);
}

#[test]
fn file_findings_applies_no_text_rule_to_a_document() {
    // Goal: Markdown may run past the limits, since a table row or a link cannot wrap.
    // Method: the Rust source of the test above under a Markdown name.
    let text = file_findings_text();

    let findings = file_findings("README.md", text.as_bytes());

    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn file_findings_reports_a_script() {
    // Goal: a script is reported by its path alone.
    // Method: a shell script by its extension.
    let findings = file_findings("tools/measure.sh", b"echo\n");

    assert_eq!(
        findings,
        ["tools/measure.sh: a script, which belongs in a Rust binary"]
    );
}

#[test]
fn file_findings_reports_rust_source_that_is_not_utf8() {
    // Goal: Rust source that is not UTF-8 is reported, since no text rule can read it.
    // Method: a byte that never starts a UTF-8 character.
    let findings = file_findings("collector/src/main.rs", b"\xff\n");

    assert_eq!(findings.len(), 1);
    assert!(
        findings[0].starts_with("collector/src/main.rs: not UTF-8"),
        "{}",
        findings[0]
    );
}

#[test]
fn file_findings_reports_a_toolchain_file() {
    // Goal: a file that pins the toolchain is reported wherever it sits, since rustup
    // installs that toolchain on the machine of anyone who runs cargo beside it.
    // Method: both names rustup reads, at the root and in a package.
    let reason = "a toolchain file, which makes rustup install a toolchain on every clone";

    let root = file_findings("rust-toolchain.toml", b"[toolchain]\n");
    let package = file_findings("collector/rust-toolchain", b"1.95.0\n");

    assert_eq!(root, [format!("rust-toolchain.toml: {reason}")]);
    assert_eq!(package, [format!("collector/rust-toolchain: {reason}")]);
}

/// Builds a function one line past `FUNCTION_LINES_MAX`, then a comment past `COLUMNS_MAX`
/// on line 72 and a discard on line 73.
fn file_findings_text() -> String {
    function_text("", FUNCTION_LINES_MAX + 1)
        + "// "
        + &"x".repeat(COLUMNS_MAX)
        + "\n"
        + "let _ = read();\n"
}

/// Lists the number of each line, counted from 1, that runs past `COLUMNS_MAX` columns.
fn long_lines(text: &str) -> Vec<usize> {
    let mut numbers = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.chars().count() > COLUMNS_MAX {
            numbers.push(index + 1);
        }
    }
    numbers
}

#[test]
fn long_lines_reports_a_line_past_the_limit() {
    // Goal: a line of 101 columns is reported by its line number, and one of 100 is not.
    // Method: two lines, the second one column past the limit.
    let text = format!(
        "{}\n{}\n",
        "x".repeat(COLUMNS_MAX),
        "x".repeat(COLUMNS_MAX + 1)
    );

    let numbers = long_lines(&text);

    assert_eq!(numbers, [2]);
}

#[test]
fn long_lines_counts_columns_and_not_bytes() {
    // Goal: a line of 100 two-byte characters is within the limit.
    // Method: one line of 100 'é', which is 200 bytes.
    let text = "é".repeat(COLUMNS_MAX);

    let numbers = long_lines(&text);

    assert!(numbers.is_empty(), "{numbers:?}");
}

/// Lists the number of the `fn` line, counted from 1, of each function that runs past
/// `FUNCTION_LINES_MAX` lines, counted from its `fn` line to its closing brace.
fn long_functions(text: &str) -> Vec<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let mut numbers = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if long_functions_opens(line) {
            if long_functions_count(&lines[index..]) > FUNCTION_LINES_MAX {
                numbers.push(index + 1);
            }
        }
    }
    numbers
}

/// Tells whether `line` opens a function, with nothing before `fn` but its visibility and
/// its qualifiers. A restricted visibility can hold a space, as `pub(in crate::tracker)`
/// does, so it is dropped whole before the line is split into words.
fn long_functions_opens(line: &str) -> bool {
    let mut rest = line.trim_start();
    if rest.starts_with("pub(") {
        match rest.find(')') {
            Some(index) => rest = &rest[index + 1..],
            None => return false,
        }
    }

    for word in rest.split_whitespace() {
        match word {
            "fn" => return true,
            "pub" | "const" | "async" | "unsafe" | "safe" | "extern" => {}
            abi if abi.starts_with('"') => {}
            _ => return false,
        }
    }
    false
}

/// Counts the lines of the function at the start of `lines`, up to its closing brace.
/// Rustfmt ends a signature with `{` before a body, and closes the body with a brace alone on
/// a line at the `fn` line's indentation. A declaration ends its signature with `;` and an
/// empty body with `{}`, so neither has lines past its signature. A function whose body no
/// brace closes runs to the end of `lines`.
fn long_functions_count(lines: &[&str]) -> usize {
    assert!(!lines.is_empty());

    let signature_count = long_functions_count_signature(lines);
    if !lines[signature_count - 1].ends_with('{') {
        return signature_count;
    }

    let first = lines[0];
    let indentation = &first[..first.len() - first.trim_start().len()];
    for (index, line) in lines.iter().enumerate() {
        if line.strip_prefix(indentation) == Some("}") {
            return index + 1;
        }
    }
    lines.len()
}

/// Counts the lines up to and including the one that ends the signature at the start of
/// `lines`, or all of them when none does.
fn long_functions_count_signature(lines: &[&str]) -> usize {
    assert!(!lines.is_empty());

    for (index, line) in lines.iter().enumerate() {
        if matches!(line.chars().last(), Some('{' | '}' | ';')) {
            return index + 1;
        }
    }
    lines.len()
}

#[test]
fn long_functions_reports_a_function_past_the_limit() {
    // Goal: a function of 71 lines is reported by its `fn` line, and one of 70 is not.
    // Method: two functions one after the other, the second one line past the limit.
    let text = function_text("", FUNCTION_LINES_MAX) + &function_text("", FUNCTION_LINES_MAX + 1);

    let numbers = long_functions(&text);

    assert_eq!(numbers, [FUNCTION_LINES_MAX + 1]);
}

#[test]
fn long_functions_counts_a_signature_over_several_lines() {
    // Goal: the count starts at the `fn` line, so a signature that rustfmt wraps counts too.
    // Method: a function of 71 lines whose signature and where clause take its first six.
    let text = "fn step(\n    count: u64,\n) -> u64\nwhere\n    u64: Copy,\n{\n".to_owned()
        + &"    step_once();\n".repeat(FUNCTION_LINES_MAX - 6)
        + "}\n";

    let numbers = long_functions(&text);

    assert_eq!(numbers, [1]);
}

#[test]
fn long_functions_skips_a_declaration_and_an_empty_body() {
    // Goal: a declaration with no body and an empty body on its `fn` line end there, and do
    // not run on into the function after them.
    // Method: a declaration and an empty function, each followed by a function at the limit.
    let text = "trait Clock {\n    fn now(&self) -> u64;\n".to_owned()
        + &function_text("    ", FUNCTION_LINES_MAX)
        + "}\n\nfn idle() {}\n"
        + &function_text("", FUNCTION_LINES_MAX);

    let numbers = long_functions(&text);

    assert!(numbers.is_empty(), "{numbers:?}");
}

#[test]
fn long_functions_ends_an_indented_function_at_its_own_closing_brace() {
    // Goal: a function inside a module ends at the brace at its own indentation, and not at
    // the module's.
    // Method: two indented functions in a module, at the limit and one line past it.
    let text = "mod tests {\n".to_owned()
        + &function_text("    ", FUNCTION_LINES_MAX)
        + &function_text("    ", FUNCTION_LINES_MAX + 1)
        + "}\n";

    let numbers = long_functions(&text);

    assert_eq!(numbers, [FUNCTION_LINES_MAX + 2]);
}

#[test]
fn long_functions_counts_a_function_behind_its_visibility_and_qualifiers() {
    // Goal: a function is measured whatever visibility and qualifiers stand before its `fn`.
    // Method: a function one line past the limit behind each prefix rustfmt can write.
    let prefixes = [
        "pub ",
        "pub(crate) ",
        "pub(super) ",
        "pub(self) ",
        "pub(in crate::tracker) ",
        "const ",
        "async ",
        "unsafe ",
        "safe ",
        "extern \"C\" ",
        "pub(crate) const unsafe extern \"C\" ",
    ];

    for prefix in prefixes {
        let text = function_text("", FUNCTION_LINES_MAX + 1).replacen(
            "fn ",
            &(prefix.to_owned() + "fn "),
            1,
        );

        let numbers = long_functions(&text);

        assert_eq!(numbers, [1], "{prefix}");
    }
}

/// Builds a function of `line_count` lines at `indentation`, counted from its `fn` line to
/// its closing brace, whose body opens with a block that closes at a deeper indentation.
fn function_text(indentation: &str, line_count: usize) -> String {
    assert!(line_count >= 5);

    let block = format!(
        "{indentation}    if ready {{\n{indentation}        step_once();\n{indentation}    }}\n"
    );
    let steps = format!("{indentation}    step_once();\n").repeat(line_count - 5);
    format!("{indentation}fn step() {{\n{block}{steps}{indentation}}}\n")
}

#[test]
fn mise_pins_the_toolchain_every_workflow_builds_with() {
    // Goal: a contributor who runs cargo through mise gets the compiler, clippy and rustfmt
    // that CI checks with and builds the released bundle with, so a change that passes there
    // passes here and ships as it was checked.
    // Method: read the Rust version from mise.toml and the toolchains each workflow git tracks
    // pins, and require the check to pin one.
    let root = repository_root();
    let mise = read_text(&root.join("mise.toml"));
    let version = mise_rust_version(&mise);

    let mut pinned = Vec::new();
    for path in repository_paths(&root) {
        if path.starts_with(".github/workflows/") {
            match fs::read_to_string(root.join(&path)) {
                Ok(workflow) => {
                    let pins = workflow_toolchains(&workflow);
                    for pin in &pins {
                        assert_eq!(*pin, version, "{path}");
                    }
                    if !pins.is_empty() {
                        pinned.push(path);
                    }
                }
                // A file deleted in the working tree stays in the index until the deletion is
                // staged.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => panic!("cannot read {path}: {error}"),
            }
        }
    }

    assert!(
        pinned
            .iter()
            .any(|path| path == ".github/workflows/check.yml"),
        "{pinned:?}"
    );
}

#[test]
fn mise_rust_version_and_workflow_toolchains_read_their_pins() {
    // Goal: each reader finds its pin in the form its file writes it, and the workflow reader
    // finds every job's pin.
    // Method: a mise table with another tool before Rust, and a workflow of two jobs.
    let mise = "[tools]\njust = \"1.59.0\"\nrust = { version = \"1.98.0\", profile = \"x\" }\n";
    let workflow = "jobs:\n  a:\n    env:\n      RUSTUP_TOOLCHAIN: 1.98.0\n  b:\n    env:\n      \
                    RUSTUP_TOOLCHAIN: 1.97.0\n";

    assert_eq!(mise_rust_version(mise), "1.98.0");
    assert_eq!(workflow_toolchains(workflow), ["1.98.0", "1.97.0"]);
}

#[test]
fn release_ships_the_bundle_check_uploads_and_builds_nothing() {
    // Goal: a rename on either side of the artifact the two workflows share fails here, at the
    // commit that makes it, rather than at the next tag, and a release never builds again what
    // check built.
    // Method: read the artifact check uploads and the ones release downloads, and require
    // release to run no cargo, rustup, mise or just.
    let root = repository_root();
    let check = read_text(&root.join(".github/workflows/check.yml"));
    let release = read_text(&root.join(".github/workflows/release.yml"));

    assert_eq!(artifact_names(&check, "upload-artifact"), ["bundle"]);
    assert_eq!(
        artifact_names(&release, "download-artifact"),
        ["bundle", "release"]
    );
    for line in release.lines() {
        let command = line
            .trim()
            .trim_start_matches("- ")
            .trim_start_matches("run: ");
        assert!(
            !["cargo", "rustup", "mise", "jdx/mise-action"]
                .iter()
                .any(|tool| line.contains(tool))
                && !command.starts_with("just "),
            "release.yml builds: {line}"
        );
    }
}

#[test]
fn artifact_names_reads_the_name_of_each_step_of_the_action() {
    // Goal: the reader finds each step's artifact and skips a step of another action.
    // Method: a download, an upload and a second download, each named in its own with block.
    let workflow = concat!(
        "      - uses: actions/download-artifact@1 # v1\n",
        "        with:\n",
        "          name: a\n",
        "      - uses: actions/upload-artifact@2 # v2\n",
        "        with:\n",
        "          name: b\n",
        "      - uses: actions/download-artifact@1 # v1\n",
        "        with:\n",
        "          path: x\n",
        "          name: c\n",
    );

    assert_eq!(artifact_names(workflow, "download-artifact"), ["a", "c"]);
    assert_eq!(artifact_names(workflow, "upload-artifact"), ["b"]);
}

/// Lists the artifact each step of `actions/<action>` names, in order. A step's inputs are
/// the lines after its `uses` up to the next step.
fn artifact_names<'a>(text: &'a str, action: &str) -> Vec<&'a str> {
    assert!(!action.is_empty());
    let uses = format!("uses: actions/{action}@");
    let lines: Vec<&str> = text.lines().collect();
    let mut names = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.contains(&uses) {
            let name = lines[index + 1..]
                .iter()
                .take_while(|input| !input.trim_start().starts_with("- "))
                .find_map(|input| input.trim().strip_prefix("name: "));
            names.push(name.unwrap_or_else(|| panic!("a step of {action} names no artifact")));
        }
    }
    names
}

/// Returns the version the `rust` entry of mise's `[tools]` table names.
fn mise_rust_version(text: &str) -> &str {
    let line = text
        .lines()
        .find(|line| line.starts_with("rust = "))
        .expect("mise.toml pins rust");
    let (_, rest) = line
        .split_once("version = \"")
        .expect("the rust entry names a version");
    let (version, _) = rest.split_once('"').expect("the version is quoted");
    assert!(!version.is_empty());
    version
}

/// Lists the toolchain each `RUSTUP_TOOLCHAIN` setting of a workflow names, in order.
fn workflow_toolchains(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("RUSTUP_TOOLCHAIN: "))
        .collect()
}

/// Tells whether the file pins the toolchain, which rustup by default installs for anyone
/// who runs cargo beside it.
fn toolchain_file(path: &str) -> bool {
    assert!(!path.is_empty());

    let name = Path::new(path).file_name().and_then(OsStr::to_str);
    matches!(name, Some("rust-toolchain" | "rust-toolchain.toml"))
}

/// Tells whether the file is a script, by its name or by a shebang on its first line.
fn script(path: &str, bytes: &[u8]) -> bool {
    assert!(!path.is_empty());

    let extension = Path::new(path)
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase);
    if matches!(
        extension.as_deref(),
        Some("sh" | "bash" | "zsh" | "py" | "pl" | "rb" | "js" | "ts" | "c" | "m")
    ) {
        true
    } else {
        // Rust opens an inner attribute with `#![`, which is not a shebang.
        if bytes.starts_with(b"#!") {
            !bytes.starts_with(b"#![")
        } else {
            false
        }
    }
}

#[test]
fn script_reports_a_shebang_and_each_script_extension() {
    // Goal: a file is a script by its first line or by its name, whatever else it holds.
    // Method: a shebang in a file with no extension, then each extension on an empty file.
    let extensions = ["sh", "bash", "zsh", "py", "pl", "rb", "js", "ts", "c", "m"];

    assert!(script(
        "tools/measure",
        b"#!/usr/bin/env python3\nprint(1)\n"
    ));
    for extension in extensions {
        assert!(
            script(&format!("tools/measure.{extension}"), b"x"),
            "{extension}"
        );
    }
}

#[test]
fn script_reports_an_extension_in_capitals() {
    // Goal: a script's extension counts whatever its case.
    // Method: one extension in capitals and one in mixed case.
    assert!(script("tools/measure.SH", b"x"));
    assert!(script("tools/measure.Py", b"x"));
}

#[test]
fn script_passes_rust_configuration_and_documents() {
    // Goal: Rust, its configuration and the documents are not scripts, and neither is a file
    // that opens with an inner attribute, which starts with `#!` as a shebang does.
    // Method: a file of each kind, with a shebang later in a document.
    assert!(!script("tidy/src/lib.rs", b"#![cfg(test)]\n"));
    assert!(!script("collector/src/main.rs", b"fn main() {}\n"));
    assert!(!script("Cargo.toml", b"[workspace]\n"));
    assert!(!script(".github/workflows/check.yml", b"name: check\n"));
    assert!(!script("README.md", b"# Flightdeck\n\n#!/bin/sh\n"));
}

/// Lists the number of each line, counted from 1, that assigns a value to `_`.
fn discards(text: &str) -> Vec<usize> {
    let mut numbers = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if discards_holds(line) {
            numbers.push(index + 1);
        }
    }
    numbers
}

/// Tells whether `line` assigns a value to `_`, in a statement, in a binding with or without
/// a type, or after a match arm's arrow or a closure's parameters.
fn discards_holds(line: &str) -> bool {
    let statement = line.trim_start();
    let binding = statement.strip_prefix("let ").unwrap_or(statement);
    if binding.starts_with("_:") {
        return true;
    }
    if discards_assigns(binding) {
        return true;
    }

    for separator in ["=> ", "| "] {
        for (position, _) in line.match_indices(separator) {
            if discards_assigns(&line[position + separator.len()..]) {
                return true;
            }
        }
    }
    false
}

/// Tells whether `text` starts by assigning to `_`. Rustfmt writes `_ =` with nothing after
/// it where it wraps the value onto the next line, and a match arm on `_` writes `_ =>`.
fn discards_assigns(text: &str) -> bool {
    match text.strip_prefix("_ =") {
        Some(rest) => !rest.starts_with(['=', '>']),
        None => false,
    }
}

#[test]
fn discards_reports_a_value_discarded_by_assignment() {
    // Goal: both statements that discard a value are reported by their line numbers.
    // Method: one of each in a function.
    let text = "fn step() {\n    let _ = read();\n    _ = write();\n}\n";

    let numbers = discards(text);

    assert_eq!(numbers, [2, 3]);
}

#[test]
fn discards_reports_a_discard_in_an_arm_a_closure_a_type_or_a_wrapped_line() {
    // Goal: a value assigned to `_` is reported wherever rustfmt can put the assignment.
    // Method: a match arm, a closure, a typed binding, and two discards rustfmt wrapped after
    // their `=`. The escaped spaces keep this test's own source free of a discard.
    let text = "fn step() {\n".to_owned()
        + "    match read() {\n"
        + "        Some(count) => _\x20= write(count),\n"
        + "        None => {}\n"
        + "    }\n"
        + "    each(|count| _\x20= write(count));\n"
        + "    let _: u64 = read();\n"
        + "    let _ =\n"
        + "        read_every_source_of_the_machine();\n"
        + "    _ =\n"
        + "        write_every_source_of_the_machine();\n"
        + "}\n";

    let numbers = discards(&text);

    assert_eq!(numbers, [3, 6, 7, 8, 10]);
}

#[test]
fn discards_passes_a_match_arm_a_closure_and_a_named_binding() {
    // Goal: a match arm on `_`, a closure that ignores its parameter and a binding with a
    // name are not discards.
    // Method: a function holding one of each, the arm after an or-pattern.
    let text = "fn step() {\n    match read() {\n        Some(_) | _ => {}\n    }\n".to_owned()
        + "    each(|_| write());\n    let total: u64 = 1;\n}\n";

    let numbers = discards(&text);

    assert!(numbers.is_empty(), "{numbers:?}");
}

/// Opens the research doc's section of recorded cases, one for each crate from outside the
/// workspace that a workspace package depends on.
const CASES_HEADING: &str = "## Crates from outside the workspace";

/// Checks a lockfile's direct dependencies from outside the workspace against the cases the
/// research doc records, and returns its findings.
fn dependency_findings(dependencies: &Dependencies<'_>) -> Vec<String> {
    let Dependencies {
        lockfile,
        members,
        research,
    } = *dependencies;
    let cases = recorded_cases(research);
    let external = external_dependencies(lockfile, members);

    let mut findings = Vec::new();
    if !research.lines().any(|line| line == CASES_HEADING) {
        findings.push(format!(
            "docs/recording-research.md: no `{CASES_HEADING}` section"
        ));
    }
    findings.extend(dependency_findings_entries(&cases));
    findings.extend(dependency_findings_uncased(&external, &cases));
    findings.extend(dependency_findings_unused(&cases, &external));
    findings
}

/// What the dependency rule reads: the lockfile, the names of the workspace's own packages,
/// and the research doc.
#[derive(Clone, Copy)]
struct Dependencies<'a> {
    lockfile: &'a str,
    members: &'a [&'a str],
    research: &'a str,
}

/// Reports each entry a case leaves empty.
fn dependency_findings_entries(cases: &[Case<'_>]) -> Vec<String> {
    let mut findings = Vec::new();
    for case in cases {
        for label in CASE_ENTRIES {
            if !case.labels_filled.contains(&label) {
                findings.push(format!(
                    "docs/recording-research.md: the case for {} says nothing under `{label}`",
                    case.name
                ));
            }
        }
    }
    assert!(findings.len() <= cases.len() * CASE_ENTRIES.len());
    findings
}

/// Reports each crate from outside the workspace that a member depends on with no case.
fn dependency_findings_uncased(external: &[&str], cases: &[Case<'_>]) -> Vec<String> {
    let mut findings = Vec::new();
    for name in external {
        if !cases.iter().any(|case| case.name == *name) {
            findings.push(format!(
                "Cargo.lock: {name} comes from outside the workspace with no case in the \
                 research doc"
            ));
        }
    }
    assert!(findings.len() <= external.len());
    findings
}

/// Reports each case whose crate no member depends on, as a case left after its crate went,
/// or under a heading that misspells its crate, would be.
fn dependency_findings_unused(cases: &[Case<'_>], external: &[&str]) -> Vec<String> {
    let mut findings = Vec::new();
    for case in cases {
        if !external.contains(&case.name) {
            findings.push(format!(
                "docs/recording-research.md: the case for {} names no crate from outside the \
                 workspace that a member depends on",
                case.name
            ));
        }
    }
    assert!(findings.len() <= cases.len());
    findings
}

/// The entries a case needs, each a line that starts with its label and goes on, on that
/// line, to say something: how much of the crate Flightdeck uses, whether code written here
/// would match its performance, and what that code would cost to maintain.
const CASE_ENTRIES: [&str; 3] = ["- Used:", "- Performance:", "- Maintenance:"];

/// A crate's case in the research doc, with the labels of the entries it fills.
struct Case<'a> {
    name: &'a str,
    labels_filled: Vec<&'static str>,
}

/// Reads the cases in the research doc's section of them, one under each `###` heading, whose
/// text is the crate's name, in backticks or not.
fn recorded_cases(research: &str) -> Vec<Case<'_>> {
    let mut cases: Vec<Case<'_>> = Vec::new();
    let mut inside = false;
    for line in research.lines() {
        if line.starts_with("## ") {
            inside = line == CASES_HEADING;
        } else {
            if inside {
                if let Some(name) = line.strip_prefix("### ") {
                    cases.push(Case {
                        name: name.trim_matches('`'),
                        labels_filled: Vec::new(),
                    });
                } else {
                    if let Some(case) = cases.last_mut() {
                        case.labels_filled.extend(recorded_cases_label(line));
                    }
                }
            }
        }
    }
    cases
}

/// Returns the label of the entry a line fills, if it starts with one and says something
/// after it.
fn recorded_cases_label(line: &str) -> Option<&'static str> {
    let label = CASE_ENTRIES.into_iter().find(|label| {
        line.strip_prefix(label)
            .is_some_and(|text| !text.trim().is_empty())
    });
    if let Some(label) = label {
        assert!(line.starts_with(label));
    }
    label
}

/// A package in a lockfile, and whether the lockfile gives its `source`. Cargo writes a
/// `source` for a package from a registry or a git repository, and none for a package it reads
/// from a path, inside the workspace or not.
struct Package<'a> {
    name: &'a str,
    sourced: bool,
    dependencies: Vec<&'a str>,
}

/// Lists the crates from outside the workspace that a package in it names as a dependency,
/// each once, in the order the lockfile first names them. A crate is from outside unless it is
/// one of the workspace's `members` and has no `source`.
fn external_dependencies<'a>(lockfile: &'a str, members: &[&str]) -> Vec<&'a str> {
    let packages = external_dependencies_packages(lockfile);
    let external = |package: &Package<'_>| package.sourced || !members.contains(&package.name);

    let mut names = Vec::new();
    for package in packages.iter().filter(|package| !external(package)) {
        for &name in &package.dependencies {
            if packages
                .iter()
                .any(|other| other.name == name && external(other))
            {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    for (index, name) in names.iter().enumerate() {
        assert!(!names[..index].contains(name));
    }
    names
}

/// Reads the packages of a lockfile in the form Cargo writes, where each `[[package]]`
/// table holds one key a line and its `dependencies` one name a line, with a version after
/// the name where two packages share it.
fn external_dependencies_packages(lockfile: &str) -> Vec<Package<'_>> {
    let mut packages: Vec<Package<'_>> = Vec::new();
    let mut inside_package = false;
    let mut inside_dependencies = false;
    for line in lockfile.lines() {
        if line.starts_with('[') {
            inside_package = line == "[[package]]";
            inside_dependencies = false;
            if inside_package {
                packages.push(Package {
                    name: "",
                    sourced: false,
                    dependencies: Vec::new(),
                });
            }
        } else {
            if inside_package {
                let Some(package) = packages.last_mut() else {
                    unreachable!("inside a package before reading one");
                };
                if inside_dependencies {
                    if line == "]" {
                        inside_dependencies = false;
                    } else {
                        let entry = line.trim().trim_end_matches(',').trim_matches('"');
                        let name = entry.split_once(' ').map_or(entry, |(name, _)| name);
                        package.dependencies.push(name);
                    }
                } else {
                    if let Some(name) = line.strip_prefix("name = ") {
                        package.name = name.trim_matches('"');
                    }
                    if line.starts_with("source = ") {
                        package.sourced = true;
                    }
                    inside_dependencies = line == "dependencies = [";
                }
            }
        }
    }
    packages
}

#[test]
fn dependency_findings_reports_each_direct_dependency_from_outside_with_no_case() {
    // Goal: a crate from outside the workspace that a workspace package depends on needs a
    // recorded case, reported once however many members depend on it, and a crate only
    // another outside crate depends on needs none.
    // Method: a lockfile where both members depend on a registry crate, one of them on the
    // other member too, and the registry crate on a third crate, against no cases.
    let research = research_text("");

    let findings = dependency_findings(&Dependencies {
        lockfile: LOCKFILE,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        ["Cargo.lock: libc comes from outside the workspace with no case in the research doc"]
    );
}

#[test]
fn dependency_findings_passes_a_dependency_with_a_full_case() {
    // Goal: a case that names how much of the crate Flightdeck uses, whether code written here
    // would match its performance, and what that code would cost to maintain admits it.
    // Method: the lockfile above against a case for `libc` with all three entries.
    let research = research_text(LIBC_CASE);

    let findings = dependency_findings(&Dependencies {
        lockfile: LOCKFILE,
        members: &MEMBERS,
        research: &research,
    });

    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn dependency_findings_reports_a_case_missing_an_entry() {
    // Goal: a case admits its crate only when it says all three things a case weighs.
    // Method: the case above with its first entry left empty, its second removed, and its
    // third saying only spaces.
    let case = LIBC_CASE
        .replace(
            "- Used: the kernel calls and the structs they fill.",
            "- Used:",
        )
        .replace("- Performance: the same calls, made the same way.\n", "")
        .replace(
            "- Maintenance: a struct to pin each time the SDK changes one.",
            "- Maintenance:   ",
        );
    let research = research_text(&case);

    let findings = dependency_findings(&Dependencies {
        lockfile: LOCKFILE,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        [
            "docs/recording-research.md: the case for libc says nothing under `- Used:`",
            "docs/recording-research.md: the case for libc says nothing under `- Performance:`",
            "docs/recording-research.md: the case for libc says nothing under `- Maintenance:`",
        ]
    );
}

#[test]
fn dependency_findings_reports_a_research_doc_with_no_section_of_cases() {
    // Goal: the rule reports a research doc that has lost its section of cases, which would
    // otherwise read as recording none.
    // Method: a full case for `libc` under a section of another name.
    let research = research_text(LIBC_CASE).replace(CASES_HEADING, "## Crates");

    let findings = dependency_findings(&Dependencies {
        lockfile: LOCKFILE,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        [
            "docs/recording-research.md: no `## Crates from outside the workspace` section",
            "Cargo.lock: libc comes from outside the workspace with no case in the research doc",
        ]
    );
}

#[test]
fn dependency_findings_reports_a_path_dependency_from_outside_the_workspace() {
    // Goal: a crate read from a path outside the workspace needs a case like a crate from a
    // registry, though Cargo writes no `source` for it.
    // Method: the lockfile above with `collector` also depending on `vendored`, a package
    // with no `source` that is not a member, against no cases.
    let lockfile = LOCKFILE.replace(" \"tidy\",\n]", " \"tidy\",\n \"vendored\",\n]")
        + "\n[[package]]\nname = \"vendored\"\nversion = \"0.1.0\"\n";
    let research = research_text("");

    let findings = dependency_findings(&Dependencies {
        lockfile: &lockfile,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        [
            "Cargo.lock: libc comes from outside the workspace with no case in the research doc",
            "Cargo.lock: vendored comes from outside the workspace with no case in the research \
             doc",
        ]
    );
}

#[test]
fn dependency_findings_reports_a_case_for_a_crate_no_member_depends_on() {
    // Goal: a case stands only for a direct dependency, so a case left after its crate went,
    // or under a heading that misspells the crate, shows.
    // Method: the full case for `libc` beside a full case for `serde`, which no package in the
    // lockfile names.
    let serde = LIBC_CASE.replace("### `libc`", "### serde");
    let research = research_text(&format!("{LIBC_CASE}\n{serde}"));

    let findings = dependency_findings(&Dependencies {
        lockfile: LOCKFILE,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        [
            "docs/recording-research.md: the case for serde names no crate from outside the \
             workspace that a member depends on"
        ]
    );
}

#[test]
fn dependency_findings_reports_a_registry_crate_named_like_a_member() {
    // Goal: a crate from a registry needs a case though it shares its name with a member.
    // Method: the lockfile above with `collector` also depending on a registry crate named
    // `tidy`, which Cargo then names with its version, against a full case for `libc`.
    let lockfile = LOCKFILE.replace(" \"tidy\",\n]", " \"tidy 0.1.0\",\n \"tidy 9.0.0\",\n]")
        + "\n[[package]]\nname = \"tidy\"\nversion = \"9.0.0\"\n"
        + "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
    let research = research_text(LIBC_CASE);

    let findings = dependency_findings(&Dependencies {
        lockfile: &lockfile,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        ["Cargo.lock: tidy comes from outside the workspace with no case in the research doc"]
    );
}

#[test]
fn dependency_findings_reads_cases_only_inside_their_section() {
    // Goal: the rule reads a case only in the section of cases, so a heading elsewhere in the
    // doc that names a crate does not admit it.
    // Method: no case in the section of cases, and a full case for `libc` in the section after
    // it.
    let research = research_text("") + "## Sources\n\n" + LIBC_CASE;

    let findings = dependency_findings(&Dependencies {
        lockfile: LOCKFILE,
        members: &MEMBERS,
        research: &research,
    });

    assert_eq!(
        findings,
        ["Cargo.lock: libc comes from outside the workspace with no case in the research doc"]
    );
}

/// The workspace's packages in the lockfile below.
const MEMBERS: [&str; 2] = ["collector", "tidy"];

/// A case for `libc`, its heading in backticks, with every entry a case needs.
const LIBC_CASE: &str = "### `libc`

- Used: the kernel calls and the structs they fill.
- Performance: the same calls, made the same way.
- Maintenance: a struct to pin each time the SDK changes one.
";

/// A lockfile as Cargo writes one, where the workspace package `collector` depends on
/// `libc`, named with its version, and on `tidy`, `tidy` depends on `libc` too, and `libc`
/// depends on `cfg-if`.
const LOCKFILE: &str = r#"version = 4

[[package]]
name = "cfg-if"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "collector"
version = "0.1.0"
dependencies = [
 "libc 0.2.190",
 "tidy",
]

[[package]]
name = "libc"
version = "0.2.190"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "cfg-if",
]

[[package]]
name = "tidy"
version = "0.1.0"
dependencies = [
 "libc 0.2.190",
]
"#;

/// Builds a research doc whose section of cases, its last, holds `cases`.
fn research_text(cases: &str) -> String {
    format!("# Research\n\n{CASES_HEADING}\n\nWhy.\n\n{cases}\n")
}

/// Lists the directories the workspace manifest names as its members, from its `members`
/// array.
fn workspace_members(manifest: &str) -> Vec<&str> {
    let Some((_, after)) = manifest.split_once("members = [") else {
        panic!("the workspace manifest lists no members");
    };
    let Some((list, _)) = after.split_once(']') else {
        panic!("the workspace manifest's members never close");
    };

    let members: Vec<&str> = list
        .split(',')
        .map(|member| member.trim().trim_matches('"'))
        .filter(|member| !member.is_empty())
        .collect();
    assert!(members.iter().all(|member| !member.is_empty()));
    members
}

/// Returns the name a package's manifest gives in its `[package]` table.
fn package_name(manifest: &str) -> &str {
    let mut inside = false;
    for line in manifest.lines() {
        if line.starts_with('[') {
            inside = line == "[package]";
        } else {
            if inside {
                if let Some(name) = line.strip_prefix("name = ") {
                    return name.trim_matches('"');
                }
            }
        }
    }
    panic!("a member's manifest names no package");
}

#[test]
fn unchecked_reads_of_saved_bytes_are_the_ones_counted() {
    // Goal: no read of saved bytes skips its CRC check unless someone counts it on purpose.
    // Method: count the unchecked reads in persistence's source outside its test files, and
    // compare the count with the number kept here.
    let root = repository_root();
    let mut count = 0;
    for path in repository_paths(&root) {
        let rust = Path::new(&path).extension() == Some(OsStr::new("rs"));
        if path.starts_with("persistence/src/") && rust && !test_file(&path) {
            count += unchecked_reads(&read_text(&root.join(&path)));
        }
    }

    assert_eq!(
        count, UNCHECKED_READS,
        "an unchecked read was added or removed"
    );
}

#[test]
fn unchecked_reads_counts_each_call() {
    // Goal: the count above sees a read added beside another.
    // Method: count the calls in text that holds two.
    let text = format!("let a = {UNCHECKED_READ});\nlet b = crate::engine::{UNCHECKED_READ});\n");

    assert_eq!(unchecked_reads(&text), 2);
}

/// One test for each source line that reads Parquet or runs SQL outside the engine.
macro_rules! engine_reads_reports {
    ($($name:ident: $line:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a Parquet read or a SQL context outside the engine fails the check, under
            // whatever path the source names it.
            // Method: apply the rule to the line the case names in a file outside the engine.
            let text = format!("fn f() {{\n    {}\n}}\n", $line);

            assert_eq!(engine_reads("viewer/src/recording.rs", &text), vec![2], "{}", $line);
        }
    )*};
}

engine_reads_reports! {
    engine_reads_reports_a_lazy_scan:
        concat!("let frame = LazyFrame::scan", "_parquet(path, args)?;");
    engine_reads_reports_a_reader: concat!("let reader = Parquet", "Reader::new(file);");
    engine_reads_reports_the_internal_deserializer: concat!(
        "let column = polars::io::parquet::", "read::_internal::to_deserializer(columns, field)?;"
    );
    engine_reads_reports_scan_sources: concat!("let sources = Scan", "Sources::Paths(paths);");
    engine_reads_reports_a_sql_context: concat!("let mut context = SQL", "Context::new();");
    engine_reads_reports_the_crates_reader:
        concat!("use polars", "_parquet::", "read::read_metadata;");
    engine_reads_reports_the_arrow_reader:
        concat!("use polars", "_parquet::arrow::read::deserialize;");
    engine_reads_reports_a_grouped_import: concat!("use polars", "_parquet::{arrow::read, write};");
    engine_reads_reports_the_parquet_reader: concat!(
        "let rows = polars", "_parquet::parquet::", "read::read_metadata(file)?;"
    );
}

#[test]
fn engine_reads_reports_a_read_in_a_file_beside_the_engine() {
    // Goal: only the engine's own files may read, so a file whose name merely begins with the
    // engine's fails the check.
    // Method: apply the rule to a read in a file named after the engine beside it.
    let text = format!("{}();\n", ENGINE_READS[0]);

    assert_eq!(
        engine_reads("persistence/src/engine_cache.rs", &text),
        vec![1]
    );
}

#[test]
fn engine_reads_passes_the_parquet_writer() {
    // Goal: the encoder outside the engine may write Parquet through the crate's writer.
    // Method: apply the rule to an import of the writer in a file outside the engine.
    let text = concat!("use polars", "_parquet::write::FileWriter;\n");

    assert!(engine_reads("persistence/src/encoder/table_writer.rs", text).is_empty());
}

#[test]
fn engine_reads_passes_the_engine_and_test_files() {
    // Goal: the engine and tests, which read what the encoder wrote on purpose, may read.
    // Method: apply the rule to a read in the engine and in each kind of test file.
    let text = format!("{}();\n", ENGINE_READS[0]);
    for path in [
        "persistence/src/engine.rs",
        "persistence/src/engine/scan.rs",
        "viewer/src/recording/table_input_tests.rs",
        "persistence/src/encoder/tests.rs",
        "persistence/tests/encoder.rs",
        "viewer/src/live_fixture.rs",
    ] {
        assert!(engine_reads(path, &text).is_empty(), "{path}");
    }
}

/// The line numbers of `text`, the file at `path`, that call a Polars read outside the engine.
fn engine_reads(path: &str, text: &str) -> Vec<usize> {
    let engine = path == "persistence/src/engine.rs" || path.starts_with("persistence/src/engine/");
    if engine || test_file(path) {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            ENGINE_READS.iter().any(|read| line.contains(read))
                || line.matches(PARQUET_CRATE).count() > line.matches(PARQUET_WRITE).count()
        })
        .map(|(index, _)| index + 1)
        .collect()
}

/// The line numbers of `text`, the file at `path`, that start a process in the `recording_files`
/// library outside the code that starts one on purpose, which no test of the library calls.
fn recording_files_process_starts(path: &str, text: &str) -> Vec<usize> {
    let library = path.starts_with("recording_files/src/");
    let on_purpose = path.starts_with("recording_files/src/bin/")
        || path == "recording_files/src/full_disk.rs"
        || path == "recording_files/src/lifecycle/child.rs";
    if !library || on_purpose {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            RECORDING_FILES_PROCESS_STARTS
                .iter()
                .any(|call| line.contains(call))
        })
        .map(|(index, _)| index + 1)
        .collect()
}

/// The unchecked reads of saved bytes `text` makes.
fn unchecked_reads(text: &str) -> usize {
    text.matches(UNCHECKED_READ).count()
}

/// Whether `path` is a file of tests, by the names the route searches leave out: a name holding
/// "tests" or "fixture", a file named tests.rs, or a file under a tests directory.
fn test_file(path: &str) -> bool {
    let name = Path::new(path)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(path);
    name.contains("tests")
        || name.contains("fixture")
        || path.split('/').any(|part| part == "tests")
}

#[test]
fn recording_files_process_starts_reports_a_start_in_a_test_of_the_library() {
    // Goal: no test of the recording_files library starts a process, since the child holds a
    // recording's lock that a test dropped until its exec, and a test that opens the recording
    // again then meets a lock nobody should hold.
    // Method: apply the rule to each call that starts a process in a file of the library's tests.
    for call in RECORDING_FILES_PROCESS_STARTS {
        let text = format!("let made = {call}path);\n");

        assert_eq!(
            recording_files_process_starts("recording_files/src/read/tests.rs", &text),
            vec![1],
            "{call}"
        );
    }
}

#[test]
fn recording_files_process_starts_passes_the_code_that_starts_one_on_purpose() {
    // Goal: the library's binaries, its disk image and its builder process, which no test of the
    // library calls, and the other crates may start processes.
    // Method: apply the rule to a start in each of those files.
    let text = format!("let made = {}path);\n", RECORDING_FILES_PROCESS_STARTS[0]);
    for path in [
        "recording_files/src/bin/recording_bench.rs",
        "recording_files/src/full_disk.rs",
        "recording_files/src/lifecycle/child.rs",
        "recording_files/tests/full_disk.rs",
        "collector/src/processes.rs",
    ] {
        assert!(
            recording_files_process_starts(path, &text).is_empty(),
            "{path}"
        );
    }
}
