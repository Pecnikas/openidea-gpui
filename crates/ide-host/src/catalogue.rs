//! What every command declares with `#[ide_command::command]`.

/// Where a command may run, from the trust decision of the window's project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrustClass {
    /// Everywhere, including Restricted Mode.
    Always,
    /// With no project open, or in a trusted project.
    OutsideRestricted,
    /// Only in a trusted project.
    Trusted,
}
