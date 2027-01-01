use crate::cli::session::{CommandSession, set_git_command_observer};
use std::process::Command;

#[test]
fn command_ids_reach_children_and_completion_is_once_per_session() {
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = events.clone();
    set_git_command_observer(
        "OPENIDEA_TEST_COMMAND_ID",
        std::sync::Arc::new(move |id, success, stderr| {
            seen.lock().unwrap().push((id, success, stderr.to_owned()));
        }),
    );
    let mut first_cmd = Command::new("git");
    let mut second_cmd = Command::new("git");
    let mut first = CommandSession::start(&mut first_cmd);
    let second = CommandSession::start(&mut second_cmd);
    let (first_id, second_id) = (first.id, second.id);
    assert_ne!(first_id, second_id);
    for (cmd, id) in [(&first_cmd, first_id), (&second_cmd, second_id)] {
        let value = cmd.get_envs().find(|(key, _)| *key == "OPENIDEA_TEST_COMMAND_ID").unwrap().1.unwrap();
        assert_eq!(value, std::ffi::OsStr::new(&id.to_string()));
    }
    drop(second); // cancellation discards this command's state
    first.finish(true, "done");
    drop(first);
    let events = events.lock().unwrap();
    let ours: Vec<_> = events.iter().filter(|(id, _, _)| *id == first_id || *id == second_id).cloned().collect();
    assert_eq!(ours, vec![(second_id, false, String::new()), (first_id, true, "done".into())]);
}
