//! Finds Rust source that no module declares. No build compiles it and nothing says so, so its
//! tests never run.
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Lists the files of `sources`, each a path from the repository's root and its text, that no
/// module declares and Cargo builds as no target.
pub(crate) fn undeclared(sources: &[(String, String)]) -> Vec<&str> {
    let declared: BTreeSet<PathBuf> = (sources.iter())
        .flat_map(|(path, text)| undeclared_modules(path, text))
        .collect();
    let paths = sources.iter().map(|(path, _)| path.as_str());
    paths
        .filter(|path| !undeclared_target(path) && !declared.contains(Path::new(path)))
        .collect()
}

/// Lists every path a module that the file `path` declares can be at. A file's modules are beside
/// it or in the directory of its name, by whether it is a crate's root, and both are listed, as
/// only one of them holds the file. Those a module with a body declares are in the directory of
/// that module's name, or of the path it gives.
fn undeclared_modules(path: &str, text: &str) -> Vec<PathBuf> {
    let file = Path::new(path);
    let beside = file.parent().unwrap_or(Path::new(""));
    let mut modules = Vec::new();
    let mut given = None;
    // The modules whose bodies a line is in, each by its directory and the line that closes it.
    let mut bodies: Vec<(&str, String)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let attribute = trimmed.strip_prefix("#[path = \"");
        if bodies.last().is_some_and(|(_, closing)| closing == line) {
            bodies.pop();
        } else if let Some(place) = attribute.and_then(|place| place.strip_suffix("\"]")) {
            given = Some(place);
        } else if let Some(name) = trimmed.strip_suffix(" {").and_then(undeclared_modules_name) {
            let indentation = &line[..line.len().strict_sub(line.trim_start().len())];
            bodies.push((given.take().unwrap_or(name), format!("{indentation}}}")));
        } else if let Some(name) = trimmed.strip_suffix(';').and_then(undeclared_modules_name) {
            let inside: PathBuf = bodies.iter().map(|(directory, _)| directory).collect();
            let places = match given.take() {
                Some(place) => vec![place.to_owned()],
                None => vec![format!("{name}.rs"), format!("{name}/mod.rs")],
            };
            for directory in [beside, &file.with_extension("")] {
                let directory = directory.join(&inside);
                modules.extend(places.iter().map(|place| plain(&directory.join(place))));
            }
        }
    }
    modules
}

/// The name of the module `item` starts, whatever its visibility.
fn undeclared_modules_name(item: &str) -> Option<&str> {
    let words: Vec<&str> = item.split_whitespace().collect();
    match words.as_slice() {
        ["mod", name] => Some(name),
        [visibility, .., "mod", name] if visibility.starts_with("pub") => Some(name),
        _ => None,
    }
}

/// Whether Cargo builds the file `path` as a crate of its own, by where it is.
fn undeclared_target(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        [.., "build.rs" | "lib.rs" | "main.rs"] | [.., "src", "bin", _] => true,
        [before @ .., "tests" | "benches" | "examples", _] => !before.contains(&"src"),
        _ => false,
    }
}

/// `path` without the parts that lead back out of a directory it names.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            assert!(plain.pop(), "{} leaves the repository", path.display());
        } else {
            plain.push(component);
        }
    }
    plain
}

#[test]
fn undeclared_reports_a_file_no_module_names() {
    // Goal: tests in a file left out of its module are found, and no file a build compiles is.
    // Method: declare a module each way a file can be one, and leave out a module's tests, and a
    // module only a comment names.
    let sources = [
        (
            "a/src/lib.rs",
            "mod held;\nmod placed;\n// See mod loose;\n",
        ),
        ("a/src/held.rs", "pub(crate) mod inner;\nmod directory;\n"),
        (
            "a/src/held/inner.rs",
            "#[cfg(test)]\n#[path = \"inner_tests.rs\"]\nmod tests;\n",
        ),
        ("a/src/held/inner_tests.rs", ""),
        ("a/src/held/directory/mod.rs", ""),
        ("a/src/held/tests.rs", ""),
        ("a/src/loose.rs", ""),
        (
            "a/src/placed.rs",
            "#[path = \"placed\"]\nmod tests {\n    mod read;\n}\nmod last;\n",
        ),
        ("a/src/placed/read.rs", ""),
        ("a/src/placed/last.rs", ""),
        ("a/src/placed/tests/read.rs", ""),
        (
            "a/src/bin/tool.rs",
            "#[path = \"../shared.rs\"]\nmod shared;\n",
        ),
        ("a/src/shared.rs", ""),
        ("a/tests/whole.rs", "mod support;\n"),
        ("a/tests/support/mod.rs", ""),
        ("a/tests/support/unused.rs", ""),
        ("a/build.rs", ""),
    ]
    .map(|(path, text)| (path.to_owned(), text.to_owned()));

    let undeclared = undeclared(&sources);

    assert_eq!(
        undeclared,
        [
            "a/src/held/tests.rs",
            "a/src/loose.rs",
            "a/src/placed/tests/read.rs",
            "a/tests/support/unused.rs"
        ]
    );
}
