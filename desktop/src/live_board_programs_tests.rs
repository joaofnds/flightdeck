use super::program_name;

#[test]
fn a_program_beside_its_app_goes_by_what_tells_it_apart() {
    // Goal: helpers of one App read apart where the App's name would fill the room.
    // Method: name an App's own executable, two helpers, one that only begins alike, and one that
    // shares nothing.
    let named = |program: &str| program_name("T3 Code", program.to_owned());

    assert_eq!(named("T3 Code"), "Main program");
    assert_eq!(named("T3 Code Helper (Renderer)"), "Helper (Renderer)");
    assert_eq!(named("T3 Codex"), "T3 Codex");
    assert_eq!(named("node"), "node");
    assert_eq!(named("T3 Code "), "T3 Code ");
}
