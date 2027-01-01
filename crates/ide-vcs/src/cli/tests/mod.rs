mod batching_tests;
#[cfg(all(test, unix))]
mod capture_tests;
mod command_session_tests;
mod git_install_tests;
mod glob_quoting_tests;
mod index_lock_tests;
#[cfg(all(test, unix))]
mod mutation_cancel_tests;
mod restrict_tests;
// Git for Windows ignores GIT_TEST_ASSUME_DIFFERENT_OWNER.
#[cfg(all(test, not(windows)))]
mod untrusted_tests;
mod wsl_git_tests;
