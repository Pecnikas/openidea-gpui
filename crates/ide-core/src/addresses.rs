//! Addresses that several crates need.

/// Maven Central, without a slash at the end.
pub const MAVEN_CENTRAL: &str = "https://repo1.maven.org/maven2";

/// `owner/name` of the repository that the releases, the official plugins and the plugin SDK are published in. A macro,
/// so that `concat!` can build constants with it.
#[macro_export]
macro_rules! repository_name {
    () => {
        "Pecnikas/openidea-gpui"
    };
}

/// The page of that repository.
pub const REPOSITORY: &str = concat!("https://github.com/", repository_name!());
