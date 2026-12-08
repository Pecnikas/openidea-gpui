//! Window tabs (web: `WindowGroupTabs`): on macOS project windows share a tabbing identifier, so the system's
//! Window › Merge All Windows puts several projects into one tabbed window, and a tab can move out again.
//! Linux window systems have no window tabs; there the items are left out.

use gpui_kit::*;

actions!(window, [MergeAllWindows, MoveTabToNewWindow, ShowAllTabs]);

/// The identifier project windows share; `None` where the platform has no window tabs.
pub fn tabbing_identifier() -> Option<String> {
    cfg!(target_os = "macos").then(|| "openidea-project".to_owned())
}

/// The items of the Window menu.
pub fn menu_items() -> Vec<MenuItem> {
    if tabbing_identifier().is_none() {
        return Vec::new();
    }
    vec![
        MenuItem::action("Merge All Windows", MergeAllWindows),
        MenuItem::action("Move Tab to New Window", MoveTabToNewWindow),
        MenuItem::action("Show All Tabs", ShowAllTabs),
    ]
}
