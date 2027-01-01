use crate::cli::batch::{base_command_line_len, batch_paths};
use crate::cli::{WINDOWS_LIMIT, command_line_limit};

fn paths(n: usize, len: usize) -> Vec<String> {
    (0..n).map(|i| format!("src/file-{i}.rs").chars().cycle().take(len).collect()).collect()
}

fn len_of(base_len: usize, batch: &[String]) -> usize {
    base_len + batch.iter().map(|p| p.len() + 3).sum::<usize>()
}

#[test]
fn empty_input_yields_no_batches() {
    let empty: Vec<String> = Vec::new();
    assert!(batch_paths(10, &empty, 100).is_empty());
}

#[test]
fn every_path_is_batched_exactly_once_and_in_order() {
    let all = paths(100, 12);
    let batches = batch_paths(50, &all, 200);
    let joined: Vec<&String> = batches.iter().flat_map(|b| b.iter()).collect();
    assert_eq!(joined, all.iter().collect::<Vec<_>>());
    assert!(batches.len() > 1);
}

#[test]
fn batches_stay_within_the_limit() {
    let all = paths(5_000, 40);
    let base = 40;
    let limit = 1_000;
    for batch in batch_paths(base, &all, limit) {
        assert!(len_of(base, batch) <= limit || batch.len() == 1);
    }
    // The whole list would not have fit one invocation.
    assert!(len_of(base, &all) > limit);
}

#[test]
fn paths_with_spaces_fit_the_windows_limit_including_quotes() {
    let all = vec![format!("directory with spaces/{}.rs", "x".repeat(15)); 5_000];
    assert_eq!(all[0].len(), 40);
    let base = base_command_line_len(&["--literal-pathspecs", "add", "-A", "--"]);
    let batches = batch_paths(base, &all, WINDOWS_LIMIT);
    assert!(batches.len() > 1);
    for batch in batches {
        assert!(len_of(base, batch) <= WINDOWS_LIMIT);
    }
}

#[test]
fn an_oversized_path_gets_its_own_batch() {
    let all = vec!["a".to_string(), "x".repeat(10_000), "b".to_string()];
    let batches = batch_paths(0, &all, 100);
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[0].to_vec(), vec!["a".to_string()]);
    assert_eq!(batches[1].to_vec(), vec!["x".repeat(10_000)]);
    assert_eq!(batches[2].to_vec(), vec!["b".to_string()]);
}

#[test]
fn the_platform_limit_is_a_positive_budget() {
    assert!(command_line_limit() > 1_000);
}
