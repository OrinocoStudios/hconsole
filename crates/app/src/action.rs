//! Everything the window can do. Shortcuts, the palette and the buttons all
//! produce an [`Action`], and one place in the app runs it.

use crate::groups::GroupId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    NewTab,
    CloseTab,
    /// Show tab N, counted from zero.
    Tab(usize),
    Ssh(String),
    /// Name the current tab, or group it: a list of what can be done (⌘G).
    TabMenu,
    RenameTab,
    /// Put the current tab in a new group.
    NewGroup,
    /// Move the current tab to this group, or out of any.
    MoveTo(Option<GroupId>),
    /// Open a tab in this group.
    TabIn(GroupId),
    RenameGroup(GroupId),
    /// Hide the group's tabs, or show them.
    Fold(GroupId),
    /// Dissolve the group; its tabs stay.
    Ungroup(GroupId),
    /// Use this account: here now, and in new conversations.
    Profile(String),
    /// Pick an account from a list (⌘U).
    Accounts,
    /// Pick which accounts the current tab's conversation may use.
    TabAccounts,
    /// Let the current tab use this account, or no longer.
    Allow(String),
    /// Set up another account for this agent and sign in to it.
    AddAccount(config::Agent),
    /// List the agent's past sessions (⌘Y).
    Past,
    /// Open a past session in a tab of its own.
    Resume(crate::past::Resume),
    NewSession,
    /// Show or hide the agent's entries in the flow.
    ToggleAgent,
    /// The editor goes from terminal to agent and back.
    ToggleMode,
    /// Show the live terminal at the prompt, or hide it again: for a shell
    /// waiting on input no mark announced (`quote>`, a background job).
    ShowTerminal,
    /// Empty the tab's flow, as `clear` does (⌘K).
    Clear,
    Palette,
}
