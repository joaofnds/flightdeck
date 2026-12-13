use super::*;
use recording_files::lines::Line;

#[test]
fn every_logical_cpu_the_cpu_page_draws_is_a_line_the_files_summarize() {
    // Goal: the CPU page's bars and heatmap draw each logical CPU's busy share outside any
    // chart's keys, so a logical CPU either can draw that no line of the files names fails
    // (TASK-224 AC #1).
    // Method: every logical CPU number below the larger of the bars' and the heatmap's bounds.
    let drawn = u32::try_from(crate::live_cpu::CPUS_MAX)
        .unwrap()
        .max(CPUS_MAX);

    let unnamed: Vec<u32> = (0..drawn)
        .filter(|&cpu| {
            Line::of(Line::LogicalCpuBusy(cpu).code(), cpu) != Some(Line::LogicalCpuBusy(cpu))
        })
        .collect();

    assert_eq!(unnamed, Vec::<u32>::new());
}
