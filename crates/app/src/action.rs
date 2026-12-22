//! Everything the window can do. Shortcuts, the palette and the buttons all
//! produce an [`Action`], and one place in the app runs it.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    NewTab,
    CloseTab,
    /// Show tab N, counted from zero.
    Tab(usize),
    Ssh(String),
    /// Use this account: here now, and in new conversations.
    Profile(String),
    /// Pick an account from a list (⌘U).
    Accounts,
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
