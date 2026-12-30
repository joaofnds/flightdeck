use super::*;

#[test]
fn the_apps_of_a_busy_mac_take_turns_of_their_own() {
    // Goal: no tick reads the paths of a large share of the programs that run.
    // Method: give 600 programs their turns, ten to a turn on average, and count the fullest.
    let mut programs = [0_u32; 60];
    for index in 0..600 {
        let executable_name = format!("program-{index}");
        let turn = Turn::of(&ProgramBytes {
            executable_name: executable_name.as_bytes(),
            app_path: None,
        });
        programs[crate::usize_from_u32(u32::try_from(turn.0).unwrap())] += 1;
    }

    let fullest = programs.into_iter().max().unwrap();
    assert!(fullest <= 25, "{fullest}");
}
