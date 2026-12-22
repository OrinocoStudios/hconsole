//! The orinoco-term window: tabs in a sidebar, the terminal, the agent's cards
//! below it and one editor at the bottom that types into the terminal or
//! talks to the agent (⌘I switches). `/switch <perfil>` moves the session.

use config::lang::tr;
use config::say;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use acp::team::{Stop, TeamEvent};
use app::accounts;
use app::action::Action;
use app::agent::{self, Ask, Command, Note, Reply, Settings};
use app::attach::{self, Attached, tilde};
use app::complete::{self, Found, Known, Place};
use app::drop;
use app::editor::{self, History, Mode, Submit};
use app::feed::{Entry, Feed, Helper, HelperState, worked_remotely};
use app::finder;
use app::flow::{self, Segment};
use app::git;
use app::groups::{self, Group, GroupId};
use app::guard::guard;
use app::palette::{self, Item};
use app::past::{self, Resume, Sessions};
use app::persist::{self, SavedSession, SavedTab, Workspace};
use app::setup::{Target, font_dirs, font_found, host_session_vars, load_config, tab_command};
use app::shell::{self, Kind};
use app::shortcuts::keys;
use app::style;
use config::{Config, UiConfig};
use harness::launch::{Dirs, Remote, installed_adapters};
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::widget::{
    Id, button, center, column, container, hover, lazy, markdown, mouse_area, opaque, operation,
    rich_text, row, rule, scrollable, space, span, stack, text, text_editor, text_input,
};
use iced::{Color, Element, Length, Size, Subscription, Task, window};
use iced_term::blocks::{Ansi, Block, NamedColor, Phase, Run};

const EDITOR: &str = "editor";
const PALETTE: &str = "palette";
const RENAME: &str = "rename";
/// Where the app keeps its own files, under the user's home.
const STATE: &str = ".local/state/orinoco-term";
/// An SSH tab opened with the app whose `ssh` ends this soon never connected.
const RECONNECT: std::time::Duration = std::time::Duration::from_secs(120);
/// How long after a change the window's state is written: a crash or ⌘Q
/// loses this much at most.
const SAVE_DELAY: std::time::Duration = std::time::Duration::from_secs(1);
/// A block card's buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockAction {
    /// Its output to the clipboard.
    Copy,
    /// Its command into the editor, to change and run again.
    Edit,
    /// Its command, typed again at the prompt.
    Rerun,
    /// Attach it to the next agent prompt.
    Ask,
}

/// How long a line sent at the prompt has to get its mark.
const SENT_GRACE: std::time::Duration = std::time::Duration::from_millis(300);
/// How long the user's shell may take to tell its `PATH`.
const STARTUP: std::time::Duration = std::time::Duration::from_secs(5);
/// The most blocks a tab keeps; older ones are dropped.
const MAX_BLOCKS: usize = 200;

fn main() -> iced::Result {
    for name in host_session_vars(std::env::vars().map(|(name, _)| name)) {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::remove_var(name) };
    }
    // A desktop launcher sets no TERM, whatever its PATH.
    let from_desktop = std::env::var_os("TERM").is_none()
        || finder::is_bare(std::env::var("PATH").ok().as_deref());
    // Without TERM, less and vim would complain.
    iced_term::setup_env();
    if from_desktop {
        settle_in();
    }
    let (width, height) = persist::load(&workspace_file(&home()))
        .and_then(|w| w.size)
        .filter(|(w, h)| *w >= 480.0 && *h >= 320.0)
        .unwrap_or((1400.0, 860.0));
    let app = iced::application(App::new, App::update, App::view);
    // No font is on every Linux: the default one comes along.
    #[cfg(target_os = "linux")]
    let app = app
        .font(include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf").as_slice())
        .font(include_bytes!("../../../assets/fonts/DejaVuSansMono-Bold.ttf").as_slice());
    app.title("HConsole")
        .window(window::Settings {
            size: Size { width, height },
            // The tabs sit in the title bar, beside the traffic lights.
            #[cfg(target_os = "macos")]
            platform_specific: window::settings::PlatformSpecific {
                title_hidden: true,
                titlebar_transparent: true,
                fullsize_content_view: true,
            },
            // Tells the desktop which launcher, and so which icon, it is.
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "hconsole".into(),
                ..Default::default()
            },
            // Closing saves the state first.
            exit_on_close_request: false,
            ..window::Settings::default()
        })
        .subscription(App::subscription)
        .theme(|_: &App| style::theme())
        .run()
}

/// Opened from the desktop: takes on what a terminal would have passed down.
fn settle_in() {
    let _ = std::env::set_current_dir(home());
    if ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("LANG", "en_US.UTF-8") };
    }
    if let Some(path) = finder::shell_path(&user_shell(), STARTUP) {
        // SAFETY: the thread that read it touches no variables.
        unsafe { std::env::set_var("PATH", path) };
    }
}

fn user_shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "/bin/zsh".into()
        } else {
            "/bin/bash".into()
        }
    })
}

/// The user's home folder.
fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

fn config_file(home: &Path) -> PathBuf {
    home.join(".config/orinoco-term/config.toml")
}

/// Where the window's state is kept between runs.
fn workspace_file(home: &Path) -> PathBuf {
    home.join(STATE).join("workspace.json")
}

struct Tab {
    target: Target,
    /// The name the user gave it, instead of its folder's or host's.
    name: Option<String>,
    group: Option<GroupId>,
    term: iced_term::Terminal,
    /// Commands the shell finished, oldest first, each with how many feed
    /// entries came before it: that places it in the flow.
    blocks: Vec<(usize, Block)>,
    /// Blocks finished so far, dropped ones included: redraws the cards
    /// only when it changes.
    finished: u64,
    /// At the prompt the live terminal hides and the editor takes input.
    phase: Phase,
    /// The shell's working directory, shown in the editor.
    cwd: Option<String>,
    /// The git branch `cwd` is on, read at each prompt.
    branch: Option<String>,
    /// A line was sent at the prompt and no mark has answered yet.
    awaiting: bool,
    /// No mark answered in time: zsh waits on input (`quote>`), so the live
    /// terminal shows until the next mark.
    waiting: bool,
    /// The user asked to see the live terminal (⌘E).
    shown: bool,
    /// A block of this tab attached to the next agent prompt.
    attached: Option<Attached>,
    /// Feed entries before this one were cleared from this tab's flow.
    since: usize,
    /// This tab's own agent conversation.
    chat: Chat,
    /// The only accounts it may use, by name; all of them when unset.
    allowed: Option<Vec<String>>,
    /// A command to run at the shell's first prompt.
    at_start: Option<String>,
    /// When an SSH tab was opened again with the app.
    reopened: Option<std::time::Instant>,
}

/// An agent conversation: each tab has its own.
#[derive(Default)]
struct Chat {
    feed: Feed,
    session: Option<Session>,
    /// The session the conversation is on, or was when the app closed: the
    /// next one started here picks it up.
    saved: Option<SavedSession>,
    /// The number of `session`, which its notes carry.
    generation: u64,
    /// Permission requests waiting for the user, oldest first.
    asking: VecDeque<(Ask, Reply)>,
    busy: bool,
    /// Stops each helper at work, by its number.
    helpers: HashMap<u64, Stop>,
    /// `saved` is a past session whose history the feed lacks.
    unseen: bool,
}

impl Chat {
    /// Ends the session and its helpers, whose notes no longer count.
    fn end_session(&mut self) {
        self.session = None;
        for (_, stop) in self.helpers.drain() {
            stop.now();
        }
        self.feed.leave_helpers();
    }
}

impl Tab {
    /// Empty the flow from here on, as `clear` does: the agent's earlier
    /// entries hide too, and come back in no other tab.
    fn clear(&mut self, entries: usize) {
        self.blocks.clear();
        self.attached = None;
        self.since = entries;
    }

    /// At the prompt the editor is the input and the live terminal hides.
    fn hides_terminal(&self) -> bool {
        self.at_prompt() && !self.shown
    }

    /// zsh waits at its prompt, not for the rest of a line.
    fn at_prompt(&self) -> bool {
        self.phase == Phase::Prompt && !self.waiting
    }

    /// The sequence number of each kept block, oldest first.
    fn numbered(&self) -> impl Iterator<Item = (u64, &Block)> {
        let first = self.finished - self.blocks.len() as u64;
        (first..).zip(self.blocks.iter().map(|(_, block)| block))
    }

    fn block(&self, seq: u64) -> Option<&Block> {
        self.numbered()
            .find_map(|(at, block)| (at == seq).then_some(block))
    }
}

struct App {
    home: PathBuf,
    shell: String,
    /// The zsh startup files that mark commands, if they could be written.
    hooks: Option<PathBuf>,
    /// The app's own ZDOTDIR, for the user's zsh files.
    user_zdotdir: Option<String>,
    config: Config,
    tabs: Vec<Tab>,
    /// Saved tabs whose shell would not start: kept for the next run.
    unopened: Vec<SavedTab>,
    current: usize,
    /// The groups tabs are in; one without tabs is gone.
    groups: Vec<Group>,
    /// The name being typed in the sidebar.
    renaming: Option<Renaming>,
    /// The tab pressed last in the sidebar, for a double click.
    pressed: Option<(u64, std::time::Instant)>,
    /// The terminal area's size, as the view last reported it.
    term_size: Option<iced::Size>,
    next_id: u64,
    prompt: text_editor::Content,
    /// Commands sent from the editor in terminal mode, for Up and Down.
    history: History,
    /// What the shell can run and what ran most, for completion.
    known: Known,
    /// What the word being typed can become, while it is listed.
    menu: Option<Menu>,
    /// Where agent threads send their notes, tagged with their generation.
    notify: UnboundedSender<(u64, Note)>,
    /// Sessions started so far, in every tab: each has its own number, and
    /// notes from a session that ended are dropped.
    generation: u64,
    mode: Mode,
    /// Whether the agent's cards are shown under the terminal.
    show_agent: bool,
    palette: Option<Palette>,
    /// The account last chosen, for new conversations.
    account: Option<String>,
    /// The SSH host of each agent session that worked on one, by its id.
    hosts: BTreeMap<String, String>,
    /// The window's size, once it said.
    size: Option<(f32, f32)>,
    /// A save is due.
    saving: bool,
}

/// What a name being typed is for: a tab, by its terminal, or a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Tab(u64),
    Group(GroupId),
}

struct Renaming {
    what: Named,
    name: String,
}

/// Two presses on a tab within this time rename it.
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(400);

/// The completions listed above the editor. They hold for the text they
/// were made for: anything that changes it leaves them behind.
struct Menu {
    found: Found,
    selected: usize,
    /// The line up to the cursor, and the tab, they are for.
    line: String,
    tab: usize,
}

/// The open command palette: what is typed and what it can run.
struct Palette {
    /// What the empty search box says.
    hint: &'static str,
    /// How `query` finds items.
    search: fn(&[Item], &str) -> Vec<Item>,
    query: String,
    items: Vec<Item>,
    /// What `query` matches, searched when it changes rather than per frame.
    found: Vec<Item>,
    /// The row ↩ runs, moved with the arrows.
    selected: usize,
    /// Set in the list of past sessions, which fills as accounts answer.
    past: Option<PastList>,
}

struct PastList {
    /// Tells this list's answers from those of one closed before.
    id: u64,
    sessions: Sessions,
    /// Accounts yet to answer.
    pending: usize,
    /// What went wrong, by account.
    failed: Vec<String>,
}

/// A running agent session and what it is pinned to.
struct Session {
    commands: Sender<Command>,
    target: Target,
    /// The folder it started in.
    cwd: PathBuf,
    /// The active profile, once the session is up.
    profile: Option<String>,
}

#[derive(Debug, Clone)]
enum Message {
    Terminal(iced_term::Event),
    Edit(text_editor::Action),
    /// Up (true) or Down past the first or last line: the editor shows the
    /// command sent before or after.
    History(bool),
    /// Tab in terminal mode: complete the word, or go down the list; back
    /// up with Shift.
    Complete(bool),
    /// An arrow in the completion list: down, or up.
    MenuStep(bool),
    /// Take the completion on this row, or the one selected.
    MenuTake(Option<usize>),
    MenuClose,
    /// Show the whole of a helper's task and reply, or a line of each.
    HelperOpen(usize),
    HelperStop(u64),
    /// A press on a tab of the sidebar.
    TabPressed(usize),
    /// A right press: what can be done with that tab, or group.
    TabMenu(usize),
    GroupMenu(GroupId),
    /// The name being typed for a tab or a group.
    Name(String),
    /// Keep that name, or the one it had.
    Named(bool),
    /// Take the suggestion in grey: all of it, or its first word.
    Suggested(bool),
    /// A line sent at the prompt had time to get its mark.
    CheckSent(u64),
    /// A file dropped on the window.
    Dropped(PathBuf),
    /// A dropped file reached the SSH host of the tab with this terminal.
    Uploaded(u64, PathBuf, Result<(), String>),
    /// A click on the block cards: typing goes back to where it belongs.
    Focus,
    /// A button on block `seq` of the current tab.
    Block(u64, BlockAction),
    /// Drop the block attached to the next prompt.
    Detach,
    Send,
    Agent(u64, Note),
    /// What an account listed for the past-session list with this id.
    Past(u64, config::Profile, Result<Vec<acp::past::Past>, String>),
    Answer(Option<String>),
    Link(markdown::Uri),
    Query(String),
    Run(Action),
    RunSelected,
    /// An arrow in the palette: down, or up.
    Step(bool),
    ClosePalette,
    Resized(Size),
    /// Write the window's state now.
    Save,
    /// The window was asked to close.
    CloseWindow,
    /// A press on the title bar's empty part: the window follows the mouse.
    DragWindow,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        let home = home();
        let saved = persist::load(&workspace_file(&home)).unwrap_or_default();
        let mut feed = Feed::default();
        let config = load_config(&config_file(&home), &home).unwrap_or_else(|e| {
            feed.notice(format!("config: {e}"));
            Config::default()
        });
        for warning in config.warnings() {
            feed.notice(format!("config: {warning}"));
        }
        style::set_font(&config.ui.font, config.ui.size());
        let font_dirs = font_dirs(&home);
        if config.ui.font != UiConfig::default().font && !font_found(&config.ui.font, &font_dirs) {
            feed.notice(say!(
                "config: font “{}” not found: using a system one",
                "config: no encuentro la fuente «{}»: se usa otra del sistema",
                config.ui.font
            ));
        }
        let hooks = shell::install(&home.join(STATE))
            .map_err(|e| {
                feed.notice(say!(
                    "no blocks, shell marks failed: {e}",
                    "bloques sin marcas del shell: {e}"
                ))
            })
            .ok();
        let (notify, notes) = unbounded();
        let show_agent = saved.show_agent || !feed.entries.is_empty();
        let mut app = Self {
            shell: user_shell(),
            hooks,
            user_zdotdir: std::env::var("ZDOTDIR").ok(),
            home,
            config,
            tabs: Vec::new(),
            unopened: Vec::new(),
            current: 0,
            groups: saved.groups,
            renaming: None,
            pressed: None,
            term_size: None,
            next_id: 0,
            prompt: text_editor::Content::new(),
            known: Known::default(),
            menu: None,
            history: saved.history.into(),
            notify,
            generation: 0,
            mode: saved.mode,
            show_agent,
            palette: None,
            account: saved.account,
            hosts: saved.hosts,
            size: saved.size,
            saving: false,
        };
        app.learn();
        app.set_prompt(&saved.draft);
        for tab in saved.tabs {
            app.restore(tab.checked());
        }
        if app.tabs.is_empty() {
            app.open(Target::Local);
        }
        app.select(saved.current.min(app.tabs.len().saturating_sub(1)));
        app.gather();
        // What went wrong at start shows in the tab in front.
        if let Some(chat) = app.chat_mut() {
            chat.feed.entries.append(&mut feed.entries);
        }
        let notes = Task::run(notes, |(generation, note)| Message::Agent(generation, note));
        (app, Task::batch([notes, operation::focus(Id::new(EDITOR))]))
    }

    fn open(&mut self, target: Target) {
        self.open_in(target, None);
    }

    /// Opens a tab as it was when the app closed. Its shell is a new one in
    /// the same folder; its agent session starts at the next prompt.
    fn restore(&mut self, saved: SavedTab) {
        let cwd = saved
            .cwd
            .clone()
            .filter(|cwd| saved.target == Target::Local && Path::new(cwd).is_dir());
        if !self.open_in(saved.target.clone(), cwd.as_deref()) {
            self.unopened.push(saved);
            return;
        }
        if let (Target::Ssh(host), Some(session)) = (&saved.target, &saved.session) {
            self.hosts.insert(session.id.clone(), host.clone());
        }
        let grouped = saved
            .group
            .filter(|id| self.groups.iter().any(|g| g.id == *id));
        let tab = self.tabs.last_mut().expect("just opened");
        tab.name = saved.name;
        tab.group = grouped;
        tab.branch = cwd.as_deref().and_then(|cwd| git::branch(Path::new(cwd)));
        tab.cwd = cwd;
        tab.reopened = matches!(tab.target, Target::Ssh(_)).then(std::time::Instant::now);
        tab.blocks = saved.blocks;
        tab.finished = saved.finished;
        tab.since = saved.since;
        tab.chat.feed = persist::load_feed(saved.feed);
        tab.chat.saved = saved.session;
        tab.allowed = saved.allowed;
        if saved.busy {
            tab.chat.feed.notice(tr(
                "the app closed while the agent was working: ask it to go on",
                "la app se cerró mientras el agente trabajaba: pídele que siga",
            ));
        }
    }

    /// The window as it is now, to be opened the same next time.
    fn workspace(&self) -> Workspace {
        let tabs = self.tabs.iter().map(|tab| SavedTab {
            target: tab.target.clone(),
            name: tab.name.clone(),
            group: tab.group,
            cwd: tab.cwd.clone(),
            blocks: tab.blocks.clone(),
            finished: tab.finished,
            since: tab.since,
            feed: persist::save_feed(&tab.chat.feed),
            session: tab.chat.saved.clone(),
            busy: tab.chat.busy,
            allowed: tab.allowed.clone(),
        });
        Workspace {
            current: self.current,
            tabs: tabs.chain(self.unopened.iter().cloned()).collect(),
            mode: self.mode,
            show_agent: self.show_agent,
            draft: self.prompt.text(),
            history: self.history.entries().to_vec(),
            size: self.size,
            account: self.account.clone(),
            hosts: self.hosts.clone(),
            groups: self.groups.clone(),
        }
    }

    /// Writes the state in a while, once for all the changes until then.
    fn save_soon(&mut self) -> Task<Message> {
        if std::mem::replace(&mut self.saving, true) {
            return Task::none();
        }
        after(SAVE_DELAY, Message::Save)
    }

    /// Opens a tab, its shell in `cwd` or else at home. Says whether it could.
    fn open_in(&mut self, target: Target, cwd: Option<&str>) -> bool {
        let (program, args) = tab_command(&target, &self.shell);
        let hooked = self.hooks.as_deref().and_then(|hooks| {
            shell::hooked(&target, &self.shell, hooks, self.user_zdotdir.clone())
        });
        let settings = iced_term::settings::Settings {
            backend: iced_term::settings::BackendSettings {
                // Only a shell given the hooks prints marks worth recording.
                marks: hooked.is_some(),
                env: hooked.as_ref().map(|h| h.env.clone()).unwrap_or_default(),
                program,
                args: hooked.map_or(args, |h| h.args),
                working_directory: Some(cwd.map_or_else(|| self.home.clone(), PathBuf::from)),
            },
            font: iced_term::settings::FontSettings {
                size: style::size(),
                font_type: style::mono(),
                ..Default::default()
            },
            theme: iced_term::settings::ThemeSettings::new(Box::new(style::terminal_palette())),
        };
        match iced_term::Terminal::new(self.next_id, settings) {
            Ok(term) => {
                self.next_id += 1;
                self.tabs.push(Tab {
                    target,
                    name: None,
                    group: None,
                    term,
                    blocks: Vec::new(),
                    finished: 0,
                    phase: Phase::Unknown,
                    cwd: None,
                    branch: None,
                    awaiting: false,
                    waiting: false,
                    shown: false,
                    attached: None,
                    since: 0,
                    chat: Chat::default(),
                    allowed: None,
                    at_start: None,
                    reopened: None,
                });
                self.select(self.tabs.len() - 1);
                true
            }
            Err(e) => {
                self.notice(format!("terminal: {e}"));
                false
            }
        }
    }

    /// Shows tab `at`, sized to the terminal area. The view only reports a
    /// size when it changes, so a tab shown after the first would keep
    /// iced_term's 80x50 px start size (2x10 cells) without this.
    fn select(&mut self, at: usize) {
        self.current = at;
        if let (Some(size), Some(tab)) = (self.term_size, self.tabs.get_mut(at)) {
            tab.term.handle(iced_term::Command::ProxyToBackend(
                iced_term::BackendCommand::Resize(Some(size), None),
            ));
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        // Terminal output only matters once it is a block, which says so.
        let changes = !matches!(
            message,
            Message::Terminal(_)
                | Message::Save
                | Message::CloseWindow
                | Message::CheckSent(_)
                | Message::Query(_)
                | Message::Past(..)
                | Message::Step(_)
        );
        let task = self.handle(message);
        if changes {
            return Task::batch([task, self.save_soon()]);
        }
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Resized(size) => self.size = Some((size.width, size.height)),
            Message::Save => {
                self.saving = false;
                let (path, workspace) = (workspace_file(&self.home), self.workspace());
                std::thread::spawn(move || {
                    if let Err(e) = persist::save(&path, &workspace) {
                        eprintln!("state not saved: {e}");
                    }
                });
            }
            Message::CloseWindow => {
                if let Err(e) = persist::save(&workspace_file(&self.home), &self.workspace()) {
                    eprintln!("state not saved: {e}");
                }
                return iced::exit();
            }
            Message::Terminal(iced_term::Event::BackendCall(id, cmd)) => {
                let Some(at) = self.tabs.iter().position(|t| t.term.id == id) else {
                    return Task::none();
                };
                // Typing in the terminal: the name in the sidebar is done.
                if let iced_term::BackendCommand::Write(_) = &cmd {
                    self.rename(true);
                }
                if let iced_term::BackendCommand::Resize(Some(size), _) = &cmd {
                    self.term_size = Some(*size);
                }
                let tab = &mut self.tabs[at];
                let after = tab.chat.feed.entries.len();
                let action = tab.term.handle(iced_term::Command::ProxyToBackend(cmd));
                let state = tab.term.take_shell_state();
                tab.finished += state.blocks.len() as u64;
                // `clear` wipes what came before it, and itself.
                let mut blocks = state.blocks;
                if let Some(last) = blocks.iter().rposition(|b| b.cleared) {
                    blocks.drain(..=last);
                    tab.clear(after);
                }
                // A block ran on the branch the last prompt read.
                let branch = &tab.branch;
                tab.blocks.extend(blocks.into_iter().map(|mut block| {
                    block.branch.clone_from(branch);
                    (after, block)
                }));
                // Every prompt confirms the directory: a checkout shows at the next one.
                if let Some(cwd) = &state.cwd {
                    tab.branch = git::branch(Path::new(cwd));
                }
                let excess = tab.blocks.len().saturating_sub(MAX_BLOCKS);
                tab.blocks.drain(..excess);
                tab.cwd = state.cwd.or(tab.cwd.take());
                // A new shell may know other commands than the last one.
                let started = tab.phase == Phase::Unknown && state.phase != Phase::Unknown;
                tab.phase = state.phase;
                let marked = state.marked;
                if marked {
                    tab.awaiting = false;
                    tab.waiting = false;
                }
                if let iced_term::actions::Action::Shutdown = action {
                    // A host that is unreachable when the app opens must not
                    // take the tab's cards and conversation with it.
                    if let Some(at) = tab.reopened.take()
                        && at.elapsed() < RECONNECT
                    {
                        let host = tab.target.to_string();
                        tab.chat.feed.notice(say!(
                            "could not reconnect to {host}: ⌘P and “{host}” opens another tab",
                            "no pude reconectar con {host}: ⌘P y «{host}» abre otra pestaña"
                        ));
                        self.show_agent = true;
                        return Task::none();
                    }
                    return Task::batch([self.close_tab(at), self.save_soon()]);
                }
                if started {
                    self.learn();
                }
                if marked {
                    let save = self.save_soon();
                    let tab = &mut self.tabs[at];
                    if tab.phase == Phase::Prompt
                        && let Some(command) = tab.at_start.take()
                    {
                        let ran = self.type_line_in(at, &command);
                        return Task::batch([save, ran]);
                    }
                    if at == self.current {
                        return Task::batch([save, self.focus_input()]);
                    }
                    return save;
                }
            }
            Message::Edit(action) => {
                // Typing here again: the name in the sidebar is done.
                self.rename(true);
                let listed = self.menu().map(|menu| menu.found.start);
                let edits = action.is_edit();
                self.prompt.perform(action);
                if edits {
                    self.relist(listed);
                }
            }
            Message::Complete(back) => {
                if self.menu().is_some() {
                    self.menu_step(!back);
                } else if !back {
                    self.complete();
                }
            }
            Message::MenuStep(down) => self.menu_step(down),
            Message::MenuTake(at) => {
                let taken = self.menu().and_then(|menu| {
                    let text = menu.found.accept(at.unwrap_or(menu.selected))?;
                    Some((menu.found.start, text))
                });
                self.menu = None;
                if let Some((start, text)) = taken {
                    self.replace_word(start, &text);
                }
                return self.focus_input();
            }
            Message::MenuClose => self.menu = None,
            Message::TabPressed(at) => {
                let Some(id) = self.tabs.get(at).map(|t| t.term.id) else {
                    return Task::none();
                };
                let double = self
                    .pressed
                    .replace((id, std::time::Instant::now()))
                    .is_some_and(|(last, when)| last == id && when.elapsed() < DOUBLE_CLICK);
                return self.run(if double {
                    Action::RenameTab
                } else {
                    Action::Tab(at)
                });
            }
            Message::TabMenu(at) => {
                self.select(at.min(self.tabs.len().saturating_sub(1)));
                return self.run(Action::TabMenu);
            }
            Message::GroupMenu(id) => {
                let menu = self.group(id).map(palette::group_menu);
                self.rename(true);
                return self.show_palette(
                    tr("what to do with the group", "qué hago con el grupo"),
                    menu.unwrap_or_default(),
                );
            }
            Message::Name(name) => {
                if let Some(renaming) = &mut self.renaming {
                    renaming.name = name;
                }
            }
            Message::Named(keep) => {
                self.rename(keep);
                return self.focus_input();
            }
            Message::Suggested(whole) => {
                let rest = self.suggestion().map(|rest| match whole {
                    true => rest.to_owned(),
                    false => complete::first_word(rest).to_owned(),
                });
                if let Some(rest) = rest {
                    let end = self.typed().map_or(0, |(line, _)| line.len());
                    self.replace_word(end, &rest);
                }
            }
            Message::History(back) => {
                let line = if back {
                    self.history.back(&self.prompt.text())
                } else {
                    self.history.forward()
                };
                if let Some(line) = line {
                    self.set_prompt(&line);
                }
            }
            Message::Focus => return self.focus_input(),
            Message::Block(seq, action) => return self.on_block(seq, action),
            Message::Detach => self.set_mode(Mode::Agent, None),
            Message::Send => return self.send(),
            Message::Dropped(path) => return self.dropped(path),
            Message::Uploaded(id, path, result) => {
                let Some(at) = self.tabs.iter().position(|t| t.term.id == id) else {
                    return Task::none();
                };
                match result {
                    Ok(()) => {
                        if let Some(text) = drop::remote_typed(&path) {
                            self.put(at, &text);
                        }
                    }
                    Err(why) => self.notice(say!(
                        "could not upload {}: {why}",
                        "no se pudo subir {}: {why}",
                        path.display()
                    )),
                }
            }
            Message::CheckSent(id) => {
                let Some(tab) = self.tabs.iter_mut().find(|t| t.term.id == id) else {
                    return Task::none();
                };
                // No prompt or command mark since: zsh wants more (`quote>`).
                if std::mem::take(&mut tab.awaiting) {
                    tab.waiting = true;
                    return self.focus_input();
                }
            }
            Message::Agent(generation, note) => {
                let owner = self
                    .tabs
                    .iter()
                    .position(|t| t.chat.session.is_some() && t.chat.generation == generation);
                match (owner, note) {
                    (Some(at), note) => self.on_note(at, note),
                    // Its conversation is gone: nobody would see it work.
                    (None, Note::Team(TeamEvent::Asked { stop, .. })) => stop.now(),
                    (None, _) => {}
                }
            }
            Message::Answer(choice) => {
                let ask = self.chat_mut().and_then(|c| c.asking.pop_front());
                if let Some((_, reply)) = ask {
                    reply.send(choice);
                }
            }
            Message::Link(uri) => {
                // Only web links: a reply must not open local files or apps.
                if uri.starts_with("https://") || uri.starts_with("http://") {
                    let _ = open::that_detached(uri);
                }
            }
            Message::Query(query) => {
                if let Some(palette) = &mut self.palette {
                    palette.found = (palette.search)(&palette.items, &query);
                    palette.query = query;
                    palette.selected = 0;
                }
            }
            Message::Past(id, profile, found) => self.on_past(id, &profile, found),
            Message::Step(down) => {
                if let Some(palette) = &mut self.palette {
                    palette.selected = palette::step(palette.selected, palette.found.len(), down);
                }
            }
            Message::RunSelected => {
                let picked = self.palette.as_mut().and_then(|p| {
                    let at = p.selected;
                    p.found.drain(..).nth(at)
                });
                if let Some(item) = picked {
                    return self.run(item.action);
                }
            }
            Message::HelperOpen(at) => {
                if let Some(Entry::Helper(helper)) =
                    self.chat_mut().and_then(|c| c.feed.entries.get_mut(at))
                {
                    helper.open = !helper.open;
                }
            }
            Message::HelperStop(id) => {
                if let Some(stop) = self.chat().and_then(|c| c.helpers.get(&id)) {
                    stop.now();
                }
            }
            Message::Run(action) => return self.run(action),
            Message::ClosePalette => return self.close_palette(),
            Message::DragWindow => return window::latest().and_then(window::drag),
        }
        Task::none()
    }

    fn new_session(&mut self) {
        if let Some(chat) = self.chat_mut() {
            chat.end_session();
            chat.saved = None;
            chat.asking.clear();
            chat.busy = false;
            chat.unseen = false;
            chat.feed.notice(tr("new session", "nueva sesión"));
        }
    }

    /// The current tab's agent conversation.
    fn chat(&self) -> Option<&Chat> {
        self.tabs.get(self.current).map(|t| &t.chat)
    }

    fn chat_mut(&mut self) -> Option<&mut Chat> {
        self.tabs.get_mut(self.current).map(|t| &mut t.chat)
    }

    fn busy(&self) -> bool {
        self.chat().is_some_and(|c| c.busy)
    }

    fn open_palette(&mut self) -> Task<Message> {
        let hosts = std::fs::read_to_string(self.home.join(".ssh/config"))
            .map(|config| palette::ssh_hosts(&config))
            .unwrap_or_default();
        let profiles: Vec<String> = self
            .config
            .ordered_profiles()
            .into_iter()
            .map(|p| p.name)
            .collect();
        let items = palette::items(&hosts, &profiles);
        let focus = self.show_palette(
            tr(
                "find an action, or ssh <host>",
                "busca una acción, o ssh <host>",
            ),
            items,
        );
        if let Some(palette) = &mut self.palette {
            palette.search = palette::search;
        }
        focus
    }

    /// The accounts, with who each is signed in as, read afresh each time.
    fn open_accounts(&mut self) -> Task<Message> {
        let mut accounts = accounts::list(&self.config, &self.home);
        accounts.retain(|a| self.allows(&a.name));
        let items = palette::accounts(&accounts, &self.account());
        self.show_palette(
            tr("choose the agent's account", "elige la cuenta del agente"),
            items,
        )
    }

    /// The past sessions of every account someone signed in to. Each agent
    /// is asked on its own thread, and the list fills as they answer.
    fn open_past(&mut self) -> Task<Message> {
        let ready = accounts::list(&self.config, &self.home);
        let profiles = self.config.profiles().into_iter();
        let profiles: Vec<_> = profiles
            .filter(|p| ready.iter().any(|a| a.name == p.name && a.ready))
            .collect();
        self.next_id += 1;
        let id = self.next_id;
        let focus = self.show_palette(
            tr("search past sessions", "busca en las sesiones pasadas"),
            Vec::new(),
        );
        if let Some(palette) = &mut self.palette {
            palette.past = Some(PastList {
                id,
                sessions: Sessions::default(),
                pending: profiles.len(),
                failed: Vec::new(),
            });
        }
        let asked = profiles.into_iter().map(|profile| {
            let (config, dirs) = (self.config.clone(), self.dirs());
            let (done, wait) = iced::futures::channel::oneshot::channel();
            std::thread::spawn(move || {
                let found = agent::past(config, dirs, &profile);
                let _ = done.send(Message::Past(id, profile, found));
            });
            Task::future(async move { wait.await.unwrap_or(Message::Focus) })
        });
        Task::batch(asked.chain([focus]))
    }

    /// Adds an account's answer to the past-session list, if it still
    /// shows. The row picked stays picked as others join.
    fn on_past(
        &mut self,
        id: u64,
        profile: &config::Profile,
        found: Result<Vec<acp::past::Past>, String>,
    ) {
        // The account in use first, then as the config has them.
        let rank = match self.config.profiles().iter().position(|p| p == profile) {
            _ if profile.name == self.account() => 0,
            at => at.map_or(usize::MAX, |at| at + 1),
        };
        let Some(palette) = &mut self.palette else {
            return;
        };
        let Some(past) = palette.past.as_mut().filter(|p| p.id == id) else {
            return;
        };
        past.pending = past.pending.saturating_sub(1);
        match found {
            Ok(found) => past
                .sessions
                .add(&profile.name, profile.agent, rank, found, &self.hosts),
            Err(why) => past.failed.push(format!("{}: {why}", profile.name)),
        }
        palette.items = past.sessions.items(past::now(), &self.home);
        let picked = palette.found.get(palette.selected).cloned();
        palette.found = (palette.search)(&palette.items, &palette.query);
        // The first row is where the list opens, not a choice.
        palette.selected = picked
            .filter(|_| palette.selected > 0)
            .and_then(|p| palette.found.iter().position(|i| i.action == p.action))
            .unwrap_or(0);
    }

    /// Opens a past session in a tab of its own, or goes to the tab that
    /// has it: two agents on one session would write over each other.
    fn resume(&mut self, past: Resume) {
        self.show_agent = true;
        let on_it = |t: &Tab| t.chat.saved.as_ref().is_some_and(|s| s.id == past.id);
        if let Some(at) = self.tabs.iter().position(on_it) {
            self.select(at);
            return;
        }
        if !past.cwd.is_dir() {
            self.notice(say!(
                "cannot open that session: the folder {} is gone",
                "no puedo abrir esa sesión: ya no existe la carpeta {}",
                past.cwd.display()
            ));
            return;
        }
        let live = past.may_be_live(past::now());
        let cwd = past.cwd.to_string_lossy().into_owned();
        let opened = match past.host {
            Some(host) => self.open_in(Target::Ssh(host), None),
            None => self.open_in(Target::Local, Some(&cwd)),
        };
        if !opened {
            return;
        }
        self.set_mode(Mode::Agent, None);
        if let Some(chat) = self.chat_mut() {
            chat.unseen = true;
            chat.saved = Some(SavedSession {
                profile: past.profile,
                id: past.id,
                cwd: past.cwd,
            });
        }
        if live {
            self.notice(
                tr("this session changed a moment ago: if another program still has it open, close it there before typing here", "esta sesión cambió hace un momento: si sigue abierta en otro programa, ciérrala allí antes de escribir aquí"),
            );
        }
        self.ask(Command::Open);
    }

    fn dirs(&self) -> Dirs {
        Dirs {
            user_home: self.home.clone(),
            state: self.home.join(STATE),
            adapters: installed_adapters(),
        }
    }

    /// Whether the current tab may use account `name`.
    fn allows(&self, name: &str) -> bool {
        let allowed = self.tabs.get(self.current).and_then(|t| t.allowed.as_ref());
        allowed.is_none_or(|names| names.iter().any(|n| n == name))
    }

    /// Why the current tab's agent has nobody to hand tasks to, if so.
    fn no_team(&self) -> Option<&'static str> {
        let tab = self.tabs.get(self.current)?;
        if matches!(tab.target, Target::Ssh(_)) {
            return Some(tr(
                "the team does not work over SSH yet: use it in a local tab",
                "el equipo aún no trabaja por SSH: úsalo en una pestaña local",
            ));
        }
        let accounts = accounts::list(&self.config, &self.home);
        let usable = accounts.iter().filter(|a| a.ready && self.allows(&a.name));
        (usable.count() < 2).then_some(tr(
            "the team needs at least two accounts: ⌘U adds them, ⌘G allows them",
            "el equipo necesita al menos dos cuentas: ⌘U las añade, ⌘G las permite",
        ))
    }

    fn open_allowed(&mut self) -> Task<Message> {
        let accounts = accounts::list(&self.config, &self.home);
        let items = palette::allowed(&accounts, |name| self.allows(name));
        self.show_palette(
            tr(
                "which accounts this tab may use",
                "qué cuentas puede usar esta pestaña",
            ),
            items,
        )
    }

    /// Lets the current tab use account `name`, or no longer. Its session
    /// closes, so agents already up do not outlive the change; the next
    /// message picks the conversation up again.
    fn allow(&mut self, name: &str) {
        if self.busy() {
            self.notice(tr(
                "the agent is busy: change the accounts when it finishes",
                "el agente está ocupado: cambia las cuentas cuando termine",
            ));
            return;
        }
        let all: Vec<_> = self.config.profiles().into_iter().map(|p| p.name).collect();
        let Some(tab) = self.tabs.get_mut(self.current) else {
            return;
        };
        match accounts::toggled(tab.allowed.as_deref(), name, &all) {
            Ok(allowed) => tab.allowed = allowed,
            Err(why) => return self.notice(why),
        }
        let kept = tab.allowed.clone();
        let chat = &mut tab.chat;
        chat.end_session();
        let out = chat
            .saved
            .take_if(|s| kept.is_some_and(|names| !names.contains(&s.profile)));
        if let Some(out) = out {
            self.notice(say!(
                "{} is no longer used in this tab: the next message starts another conversation",
                "{} ya no se usa en esta pestaña: el próximo mensaje empieza otra conversación",
                out.profile
            ));
        }
    }

    /// The account the current tab's conversation is on, or would start on.
    fn account(&self) -> String {
        let chat = self.chat();
        let live = chat.and_then(|c| c.session.as_ref()?.profile.clone());
        let saved = || chat.and_then(|c| Some(c.saved.as_ref()?.profile.clone()));
        let chosen = || {
            let named = |p: &config::Profile| Some(&p.name) == self.account.as_ref();
            self.account
                .clone()
                .filter(|name| self.allows(name) && self.config.profiles().iter().any(named))
        };
        let first = || {
            let all = self.config.profiles().into_iter().map(|p| p.name);
            let mut names = self.config.relay_order().into_iter().chain(all);
            names.find(|name| self.allows(name))
        };
        live.or_else(saved)
            .or_else(chosen)
            .or_else(first)
            .unwrap_or_default()
    }

    /// Uses account `name` from here on: this tab's conversation moves to
    /// it, and new ones start on it. One picked from a list that nobody
    /// signed in to asks for that; one `typed` goes ahead, as its login may
    /// be one the list cannot see, and the agent says when it has none.
    fn use_account(&mut self, name: String, typed: bool) {
        if self.busy() {
            self.notice(tr(
                "the agent is busy: switch when it finishes",
                "el agente está ocupado: cambia cuando termine",
            ));
            return;
        }
        let accounts = accounts::list(&self.config, &self.home);
        let Some(account) = accounts.iter().find(|a| a.name == name) else {
            self.notice(say!(
                "there is no account “{name}”: ⌘U lists them",
                "no hay ninguna cuenta «{name}»: ⌘U las muestra"
            ));
            return;
        };
        if !self.allows(&name) {
            self.notice(say!(
                "this tab may not use “{name}”: ⌘G changes its accounts",
                "esta pestaña no puede usar «{name}»: ⌘G cambia sus cuentas"
            ));
            return;
        }
        if !account.ready && !typed {
            self.sign_in(&name);
            return;
        }
        let talking = self
            .chat()
            .is_some_and(|c| c.session.is_some() || c.saved.is_some());
        if talking && self.account() != name {
            self.switch(&name);
        }
        self.account = Some(name);
    }

    /// Adds an account for `agent` to the config and opens its login.
    fn add_account(&mut self, agent: config::Agent) {
        let profile = accounts::next(&self.config, agent, &self.home);
        if let Err(why) = self.write_account(&profile) {
            self.notice(say!("account not added: {why}", "cuenta no añadida: {why}"));
            return;
        }
        self.sign_in(&profile.name);
    }

    fn write_account(&mut self, profile: &config::Profile) -> Result<(), String> {
        let path = config_file(&self.home);
        let text = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read.map_err(|e| e.to_string())?,
        };
        let text = accounts::added(&text, profile)?;
        if let Some(dir) = &profile.home {
            harness::home::create_private_dir(dir).map_err(|e| e.to_string())?;
        }
        accounts::write(&path, &text).map_err(|e| e.to_string())?;
        self.config = load_config(&path, &self.home)?;
        Ok(())
    }

    /// Opens a tab that runs the login of account `name`: the user
    /// completes it there.
    fn sign_in(&mut self, name: &str) {
        let profiles = self.config.profiles();
        let Some(profile) = profiles.iter().find(|p| p.name == name) else {
            return;
        };
        let command = accounts::login_command(profile);
        if !self.open_in(Target::Local, None) {
            return;
        }
        self.mode = Mode::Shell;
        self.notice(say!(
            "sign in to “{name}” in this tab, then choose it with ⌘U",
            "inicia sesión en «{name}» en esta pestaña; después elígela con ⌘U"
        ));
        if self.hooks.is_some() && Kind::of(&self.shell).is_some() {
            self.tabs.last_mut().expect("just opened").at_start = Some(command);
        } else {
            // No mark says when this shell is ready: it reads this then.
            let _ = self.type_line(&command);
        }
    }

    fn show_palette(&mut self, hint: &'static str, items: Vec<Item>) -> Task<Message> {
        self.palette = Some(Palette {
            hint,
            search: palette::matching,
            query: String::new(),
            found: items.clone(),
            items,
            selected: 0,
            past: None,
        });
        operation::focus(Id::new(PALETTE))
    }

    fn close_palette(&mut self) -> Task<Message> {
        self.palette = None;
        operation::focus(Id::new(EDITOR))
    }

    fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    /// Lets the user type the name of `what`, starting from the one it has.
    fn start_renaming(&mut self, what: Named) -> Task<Message> {
        let name = match what {
            Named::Group(id) => self.group(id).map(|g| g.name.clone()),
            Named::Tab(id) => {
                let tab = self.tabs.iter().find(|t| t.term.id == id);
                tab.map(|t| self.tab_title(t))
            }
        };
        let Some(name) = name else {
            return Task::none();
        };
        self.renaming = Some(Renaming { what, name });
        Task::batch([
            operation::focus(Id::new(RENAME)),
            operation::select_all(Id::new(RENAME)),
        ])
    }

    /// Ends the renaming, if any; `keep` gives the name typed. A tab left
    /// blank goes back to its automatic name, a group keeps its own.
    fn rename(&mut self, keep: bool) {
        let Some(Renaming { what, name }) = self.renaming.take().filter(|_| keep) else {
            return;
        };
        let name = groups::named(&name);
        match what {
            Named::Tab(id) => {
                let Some(at) = self.tabs.iter().position(|t| t.term.id == id) else {
                    return;
                };
                // Unchanged, the automatic name still follows the folder.
                if name.as_deref() != Some(self.tab_title(&self.tabs[at]).as_str()) {
                    self.tabs[at].name = name;
                }
            }
            Named::Group(id) => {
                let group = self.groups.iter_mut().find(|g| g.id == id);
                if let Some((group, name)) = group.zip(name) {
                    group.name = name;
                }
            }
        }
    }

    /// Moves the current tab to group `to`, or out of any.
    fn move_to(&mut self, to: Option<GroupId>) {
        if self.current >= self.tabs.len() {
            return;
        }
        let of: Vec<_> = self.tabs.iter().map(|t| t.group).collect();
        let at = groups::place(&of, self.current, to);
        let mut tab = self.tabs.remove(self.current);
        tab.group = to;
        self.tabs.insert(at, tab);
        self.current = at;
        self.drop_empty_groups();
    }

    /// Puts each group's tabs together, the current one still in front.
    fn gather(&mut self) {
        let of: Vec<_> = self.tabs.iter().map(|t| t.group).collect();
        let order = groups::gathered(&of);
        self.current = order.iter().position(|at| *at == self.current).unwrap_or(0);
        let mut tabs: Vec<_> = self.tabs.drain(..).map(Some).collect();
        self.tabs = order.iter().filter_map(|at| tabs[*at].take()).collect();
        self.drop_empty_groups();
    }

    fn drop_empty_groups(&mut self) {
        let (tabs, unopened) = (&self.tabs, &self.unopened);
        self.groups.retain(|g| {
            tabs.iter().any(|t| t.group == Some(g.id))
                || unopened.iter().any(|t| t.group == Some(g.id))
        });
    }

    /// Runs what a shortcut, the palette or a button asked for.
    fn run(&mut self, action: Action) -> Task<Message> {
        // Doing anything else keeps the name typed so far.
        self.rename(true);
        if action == Action::Palette && self.palette.is_none() {
            return self.open_palette();
        }
        // Anything else, the palette's toggle included, closes it.
        self.palette = None;
        match action {
            Action::Accounts => return self.open_accounts(),
            Action::TabAccounts => return self.open_allowed(),
            Action::Allow(name) => {
                self.allow(&name);
                return self.open_allowed();
            }
            Action::AddAccount(agent) => self.add_account(agent),
            // A new tab starts with the agent.
            Action::NewTab => {
                self.open(Target::Local);
                self.set_mode(Mode::Agent, None);
            }
            Action::TabMenu => {
                let own = self.tabs.get(self.current).and_then(|t| t.group);
                let menu = palette::tab_menu(&self.groups, own);
                return self.show_palette(
                    tr("what to do with the tab", "qué hago con la pestaña"),
                    menu,
                );
            }
            Action::RenameTab => {
                if let Some(id) = self.tabs.get(self.current).map(|t| t.term.id) {
                    return self.start_renaming(Named::Tab(id));
                }
            }
            Action::NewGroup => {
                let group = groups::fresh(&self.groups);
                let id = group.id;
                self.groups.push(group);
                self.move_to(Some(id));
                return self.start_renaming(Named::Group(id));
            }
            Action::MoveTo(to) => self.move_to(to),
            Action::TabIn(id) => {
                if self.open_in(Target::Local, None) {
                    self.set_mode(Mode::Agent, None);
                    self.move_to(Some(id));
                }
            }
            Action::RenameGroup(id) => return self.start_renaming(Named::Group(id)),
            Action::Fold(id) => {
                if let Some(group) = self.groups.iter_mut().find(|g| g.id == id) {
                    group.folded = !group.folded;
                }
            }
            Action::Ungroup(id) => {
                for tab in self.tabs.iter_mut().filter(|t| t.group == Some(id)) {
                    tab.group = None;
                }
                for tab in self.unopened.iter_mut().filter(|t| t.group == Some(id)) {
                    tab.group = None;
                }
                self.drop_empty_groups();
            }
            Action::CloseTab => return self.close_tab(self.current),
            Action::Tab(at) if at < self.tabs.len() => self.select(at),
            Action::Ssh(host) => self.open(Target::Ssh(host)),
            Action::Profile(profile) => self.use_account(profile, false),
            Action::NewSession => self.new_session(),
            Action::Past => return self.open_past(),
            Action::Resume(past) => self.resume(past),
            Action::ToggleAgent => self.show_agent = !self.show_agent,
            Action::ToggleMode => {
                let attached = self.current_tab_mut().and_then(|t| t.attached.take());
                self.set_mode(self.mode.toggled(), attached);
            }
            Action::ShowTerminal => {
                if let Some(tab) = self.tabs.get_mut(self.current) {
                    tab.shown = !tab.shown;
                }
            }
            Action::Clear => {
                if let Some(tab) = self.tabs.get_mut(self.current) {
                    tab.clear(tab.chat.feed.entries.len());
                }
            }
            Action::Tab(_) | Action::Palette => {}
        }
        self.focus_input()
    }

    /// Typing follows the shell: the editor at the prompt, the terminal
    /// while a command runs (Ctrl-C, passwords) or when it shows anyway.
    fn focus_input(&self) -> Task<Message> {
        // A command ending in the tab does not take the keyboard from a name
        // or a search being typed.
        if self.renaming.is_some() {
            return operation::focus(Id::new(RENAME));
        }
        if self.palette.is_some() {
            return operation::focus(Id::new(PALETTE));
        }
        match self.tabs.get(self.current) {
            Some(tab) if tab.phase == Phase::Running || tab.waiting || tab.shown => {
                operation::focus(tab.term.widget_id().clone())
            }
            _ => operation::focus(Id::new(EDITOR)),
        }
    }

    /// Closes tab `at`, and the window with the last one.
    fn close_tab(&mut self, at: usize) -> Task<Message> {
        if at < self.tabs.len() {
            self.tabs.remove(at).chat.end_session();
            // The tab in front stays there when one before it goes.
            if at < self.current {
                self.current -= 1;
            }
        }
        if self.tabs.is_empty() {
            return Task::done(Message::CloseWindow);
        }
        self.drop_empty_groups();
        self.select(self.current.min(self.tabs.len() - 1));
        Task::none()
    }

    /// A notice the user must see, so the agent area opens to show it.
    fn notice(&mut self, text: impl Into<String>) {
        if let Some(chat) = self.chat_mut() {
            chat.feed.notice(text);
        }
        self.show_agent = true;
    }

    /// Whether the agent is busy, so the editor's agent mode waits.
    fn locked(&self) -> bool {
        self.mode == Mode::Agent && self.busy()
    }

    fn switch(&mut self, name: &str) {
        let profiles = self.config.profiles();
        let Some(profile) = profiles.into_iter().find(|p| p.name == name) else {
            return;
        };
        self.user(&format!("/switch {name}"));
        self.ask(Command::Switch(profile));
    }

    fn send(&mut self) -> Task<Message> {
        if self.locked() {
            return Task::none();
        }
        let line = std::mem::take(&mut self.prompt).text();
        // What a running program reads, a password perhaps, is no command.
        if self.mode == Mode::Shell && !self.running() {
            self.history.push(&line);
            self.known.ran(line.trim_end());
        }
        if self.mode == Mode::Agent
            && editor::asks_the_team(&line)
            && let Some(why) = self.no_team()
        {
            self.prompt = text_editor::Content::with_text(&line);
            self.notice(why);
            return Task::none();
        }
        let attached = self.current_tab_mut().and_then(|t| t.attached.take());
        let submitted = match editor::submit(self.mode, &line) {
            // A block alone is a question too: the default one.
            Submit::Nothing if attached.is_some() => {
                Submit::Prompt(attach::default_question().into())
            }
            submitted => submitted,
        };
        let command = match submitted {
            Submit::Shell(line) => return self.type_line(&line),
            Submit::Nothing => return Task::none(),
            Submit::Prompt(text) => match attached {
                Some(attached) => {
                    self.user(&format!("📎 {} · {text}", attached.label));
                    Command::Prompt(attached.prompt(&editor::for_the_agent(&text)))
                }
                None => {
                    self.user(&text);
                    Command::Prompt(editor::for_the_agent(&text))
                }
            },
            Submit::Switch(profile) => {
                self.use_account(profile, true);
                return Task::none();
            }
        };
        self.ask(command);
        Task::none()
    }

    /// Types `line` and Return into the current tab, as if at its prompt.
    fn type_line(&mut self, line: &str) -> Task<Message> {
        self.type_line_in(self.current, line)
    }

    fn type_line_in(&mut self, at: usize, line: &str) -> Task<Message> {
        let Some(tab) = self.tabs.get_mut(at) else {
            return Task::none();
        };
        let bytes = editor::shell_line(line, tab.term.bracketed_paste());
        tab.term.handle(iced_term::Command::ProxyToBackend(
            iced_term::BackendCommand::Write(bytes),
        ));
        if tab.phase != Phase::Prompt {
            return Task::none();
        }
        // A command or an empty Enter answers with a mark at once;
        // silence means zsh waits for more of the line.
        tab.awaiting = true;
        after(SENT_GRACE, Message::CheckSent(tab.term.id))
    }

    /// A dropped file: its path goes where the input goes. In an SSH tab the
    /// file is copied to the host first, and the host's path goes instead.
    fn dropped(&mut self, path: PathBuf) -> Task<Message> {
        let Some(tab) = self.tabs.get(self.current) else {
            return Task::none();
        };
        let Target::Ssh(host) = &tab.target else {
            match path.to_str().and_then(drop::typed) {
                Some(text) => self.put(self.current, &text),
                None => self.notice(tr(
                    "that file name has control characters: not typing it",
                    "ese nombre de archivo tiene caracteres de control: no lo escribo",
                )),
            }
            return Task::none();
        };
        if drop::remote_typed(&path).is_none() {
            self.notice(tr(
                "that file name has control characters: not uploading it",
                "ese nombre de archivo tiene caracteres de control: no lo subo",
            ));
            return Task::none();
        }
        let (host, id) = (host.clone(), tab.term.id);
        self.notice(say!(
            "uploading {} to {host}:~/{}…",
            "subiendo {} a {host}:~/{}…",
            path.display(),
            drop::UPLOADS
        ));
        let (done, wait) = iced::futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let result = drop::upload(&host, &path);
            let _ = done.send(Message::Uploaded(id, path, result));
        });
        Task::future(async move { wait.await.unwrap_or(Message::Focus) })
    }

    /// Types `text` where tab `at` takes input: the editor while it is the
    /// input (agent mode, or the shell at its prompt), else the terminal.
    fn put(&mut self, at: usize, text: &str) {
        let editor =
            at == self.current && (self.mode == Mode::Agent || self.tabs[at].hides_terminal());
        if editor {
            self.prompt
                .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                    std::sync::Arc::new(text.to_owned()),
                )));
            return;
        }
        self.tabs[at]
            .term
            .handle(iced_term::Command::ProxyToBackend(
                iced_term::BackendCommand::Write(text.as_bytes().to_vec()),
            ));
    }

    /// Reads again what the shell can run and has run.
    fn learn(&mut self) {
        if let Some(hooks) = &self.hooks {
            self.known = Known::read(
                &hooks.join(shell::NAMES),
                Kind::of(&self.shell),
                self.history.entries(),
            );
        }
    }

    /// A program has the current tab, or zsh waits for the rest of a line.
    fn running(&self) -> bool {
        let tab = self.tabs.get(self.current);
        tab.is_some_and(|t| t.phase == Phase::Running || t.waiting)
    }

    /// While a command is typed with nothing selected, the cursor's line up
    /// to the cursor, and whether the text ends there.
    fn typed(&self) -> Option<(String, bool)> {
        let cursor = self.prompt.cursor();
        if self.mode != Mode::Shell || self.running() || cursor.selection.is_some() {
            return None;
        }
        let line = self.prompt.line(cursor.position.line)?;
        let before = line.text.get(..cursor.position.column)?;
        let last = cursor.position.line + 1 == self.prompt.line_count();
        Some((before.to_owned(), last && before.len() == line.text.len()))
    }

    /// The rest of the most used command that starts with what is typed.
    fn suggestion(&self) -> Option<&str> {
        let (line, ends) = self.typed()?;
        if !ends || self.prompt.line_count() > 1 || self.menu().is_some() {
            return None;
        }
        // Past the editor's width its text wraps and the suggestion could not
        // follow it: what does not show must not be taken either.
        let width = self.size.map_or(1400.0, |(width, _)| width) - 420.0;
        let fits = line.chars().count() as f32 * style::size() * 0.6 < width;
        self.known.suggestion(&line).filter(|_| fits)
    }

    /// The completion list, if it is still for what is typed.
    fn menu(&self) -> Option<&Menu> {
        let menu = self.menu.as_ref()?;
        let (line, _) = self.typed()?;
        (menu.tab == self.current && menu.line == line).then_some(menu)
    }

    /// What the word at the cursor can become.
    fn find(&self) -> Option<Found> {
        let (line, _) = self.typed()?;
        let tab = self.tabs.get(self.current)?;
        // This Mac's files and commands say nothing about another host.
        if tab.target != Target::Local {
            return None;
        }
        let place = Place {
            cwd: tab.cwd.as_deref().map(Path::new),
            home: &self.home,
        };
        complete::complete(&line, &self.known, &place)
    }

    /// Lists `found`, or closes the list.
    fn list(&mut self, found: Option<Found>) {
        self.menu = found.zip(self.typed()).map(|(found, (line, _))| Menu {
            found,
            selected: 0,
            line,
            tab: self.current,
        });
    }

    /// After an edit: `/` at the start lists the most used commands, and a
    /// list open for the word at `listed` follows what is typed.
    fn relist(&mut self, listed: Option<usize>) {
        let line = self.typed().map(|(line, _)| line).unwrap_or_default();
        let found = Some(self.prompt.line_count())
            .filter(|lines| *lines == 1)
            .and_then(|_| complete::most_used(&line, &self.known))
            .or_else(|| {
                let start = listed?;
                self.find().filter(|f| f.start == start && !f.settled())
            });
        self.list(found);
    }

    /// Completes the word at the cursor as far as it is certain, and lists
    /// what it can become if there is more than one way on.
    fn complete(&mut self) {
        let Some(found) = self.find() else {
            return;
        };
        if let ([_], Some(only)) = (found.items.as_slice(), found.accept(0)) {
            self.replace_word(found.start, &only);
            return;
        }
        if let Some(common) = found.common() {
            self.replace_word(found.start, &common);
        }
        self.list(Some(found));
    }

    fn menu_step(&mut self, down: bool) {
        if let Some(menu) = &mut self.menu {
            menu.selected = palette::step(menu.selected, menu.found.items.len(), down);
        }
    }

    /// Puts `text` in place of what goes from column `start` to the cursor.
    fn replace_word(&mut self, start: usize, text: &str) {
        let position = self.prompt.cursor().position;
        // The blank after a completed word may be there already.
        let blank = self
            .prompt
            .line(position.line)
            .is_some_and(|line| line.text[position.column..].starts_with(' '));
        let text = if blank { text.trim_end() } else { text };
        self.prompt.move_to(text_editor::Cursor {
            position,
            selection: Some(text_editor::Position {
                line: position.line,
                column: start,
            }),
        });
        self.prompt
            .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                std::sync::Arc::new(text.to_owned()),
            )));
    }

    /// Puts `line` in the editor, the cursor at its end.
    fn set_prompt(&mut self, line: &str) {
        self.prompt = text_editor::Content::with_text(line);
        self.prompt
            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
    }

    fn current_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.current)
    }

    /// Switches the editor's mode. Only agent mode keeps a block attached,
    /// to the current tab.
    fn set_mode(&mut self, mode: Mode, attached: Option<Attached>) {
        self.mode = mode;
        let attached = attached.filter(|_| mode == Mode::Agent);
        if let Some(tab) = self.current_tab_mut() {
            tab.attached = attached;
        }
    }

    /// Runs a block card's button.
    fn on_block(&mut self, seq: u64, action: BlockAction) -> Task<Message> {
        let Some((tab, block)) = self
            .tabs
            .get(self.current)
            .and_then(|tab| Some((tab, tab.block(seq)?)))
        else {
            return Task::none();
        };
        match action {
            BlockAction::Copy => iced::clipboard::write(block.text()),
            BlockAction::Edit => {
                let command = block.command.clone();
                self.set_prompt(&command);
                self.set_mode(Mode::Shell, None);
                operation::focus(Id::new(EDITOR))
            }
            BlockAction::Rerun if !tab.at_prompt() => {
                self.notice(tr(
                    "the terminal is busy: rerun it when the prompt is back",
                    "la terminal está ocupada: repite cuando vuelva el prompt",
                ));
                Task::none()
            }
            BlockAction::Rerun => {
                let command = block.command.clone();
                self.type_line(&command)
            }
            BlockAction::Ask => {
                let attached = Attached::new(block);
                self.set_mode(Mode::Agent, Some(attached));
                operation::focus(Id::new(EDITOR))
            }
        }
    }

    /// What the user said, in the current tab's conversation.
    fn user(&mut self, text: &str) {
        if let Some(chat) = self.chat_mut() {
            chat.feed.user(text);
        }
    }

    /// Sends `command` to the current tab's session, starting one if needed.
    fn ask(&mut self, command: Command) {
        self.show_agent = true;
        if let Some(chat) = self.session() {
            chat.busy = true;
            let _ = chat.session.as_ref().map(|s| s.commands.send(command));
        }
    }

    /// The current tab's conversation, its session started on the tab's
    /// host, in the tab's folder, if there is none.
    fn session(&mut self) -> Option<&mut Chat> {
        let first = Some(self.account()).filter(|name| !name.is_empty());
        let tab = self.tabs.get(self.current)?;
        if tab.chat.session.is_none() {
            let target = tab.target.clone();
            // The agent starts where its saved session did, or else where
            // this tab's shell is.
            let saved = tab.chat.saved.clone().filter(|s| s.cwd.is_dir());
            let cwd = match (&saved, &target, &tab.cwd) {
                (Some(saved), _, _) => saved.cwd.clone(),
                (None, Target::Local, Some(cwd)) => PathBuf::from(cwd),
                _ => self.home.clone(),
            };
            let remote = match &target {
                Target::Local => None,
                Target::Ssh(host) => Some(Remote {
                    program: beside_exe("orinoco-remote"),
                    host: host.clone(),
                    root: "~".into(),
                }),
            };
            let settings = Settings {
                config: self.config.clone(),
                dirs: self.dirs(),
                cwd: cwd.clone(),
                remote,
                first,
                allowed: tab.allowed.clone(),
                helpers: accounts::list(&self.config, &self.home)
                    .into_iter()
                    .filter(|a| a.ready)
                    .map(|a| a.name)
                    .collect(),
                team_program: beside_exe("orinoco-remote"),
                saved: saved.map(|s| agent::Saved {
                    profile: s.profile,
                    session_id: s.id,
                    show: tab.chat.unseen,
                }),
            };
            self.generation += 1;
            let generation = self.generation;
            let notify = self.notify.clone();
            let commands = agent::spawn(settings, move |note| {
                let _ = notify.unbounded_send((generation, note));
            });
            let chat = &mut self.tabs[self.current].chat;
            chat.generation = generation;
            chat.session = Some(Session {
                commands,
                target,
                cwd,
                profile: None,
            });
        }
        self.chat_mut()
    }

    /// A note from the session of tab `at`.
    fn on_note(&mut self, at: usize, note: Note) {
        let chat = &mut self.tabs[at].chat;
        let set_profile = |chat: &mut Chat, profile: String| {
            if let Some(session) = &mut chat.session {
                session.profile = Some(profile);
            }
        };
        match note {
            Note::Session(now) => {
                if let Some(session) = &chat.session {
                    if let Target::Ssh(host) = &session.target {
                        self.hosts.insert(now.session_id.clone(), host.clone());
                    }
                    chat.unseen = false;
                    chat.saved = Some(SavedSession {
                        profile: now.profile.clone(),
                        id: now.session_id,
                        cwd: session.cwd.clone(),
                    });
                }
                set_profile(chat, now.profile);
            }
            Note::Event(event) => {
                if let acp::driver::Event::Relay { to, .. } = &event {
                    set_profile(chat, to.clone());
                }
                chat.feed.apply(&event);
                // Sessions older than `hosts` do not say where they worked.
                if let acp::driver::Event::Replayed(updates) = &event
                    && worked_remotely(updates)
                    && chat
                        .session
                        .as_ref()
                        .is_some_and(|s| s.target == Target::Local)
                {
                    chat.feed.notice(
                        tr("careful: this session worked on an SSH host, but here its commands run on this Mac", "ojo: esta sesión trabajaba en un host SSH, pero aquí sus comandos corren en este Mac"),
                    );
                }
            }
            Note::Team(event) => {
                match &event {
                    TeamEvent::Asked { id, stop, .. } => {
                        chat.helpers.insert(*id, stop.clone());
                    }
                    TeamEvent::Done { id, .. } => {
                        chat.helpers.remove(id);
                    }
                    TeamEvent::Step { .. } => {}
                }
                chat.feed.team(event);
            }
            Note::Permission(ask, reply) => chat.asking.push_back((ask, reply)),
            Note::Done(outcome) => {
                chat.busy = false;
                if let Err(e) = outcome {
                    chat.feed.notice(e);
                    self.show_agent = true;
                    // Failed before it came up: the thread is gone, start afresh next time.
                    if chat.session.as_ref().is_some_and(|s| s.profile.is_none()) {
                        chat.end_session();
                    }
                }
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let term: Element<'_, Message> = match self.tabs.get(self.current) {
            Some(tab) => iced_term::TerminalView::show(&tab.term).map(Message::Terminal),
            None => text(say!("could not open any terminal with {}: check $SHELL. Your tabs are still saved.", "no pude abrir ninguna terminal con {}: revisa $SHELL. Tus pestañas siguen guardadas.",
                self.shell
            ))
            .into(),
        };
        let mut body = column![];
        let current = self.tabs.get(self.current);
        // At the prompt the editor is the input: the live terminal hides.
        let at_prompt = current.is_some_and(Tab::hides_terminal);
        let flow = self.flow(current);
        let has_flow = flow.is_some();
        // A tab without blocks (ssh, bash) works in the terminal itself.
        let plain = current.is_none_or(|t| t.blocks.is_empty());
        if let Some(flow) = flow {
            body = body.push(
                mouse_area(
                    container(scrollable(flow).anchor_bottom().height(Length::Fill))
                        .height(Length::FillPortion(if plain { 2 } else { 3 })),
                )
                .on_press(Message::Focus)
                .interaction(iced::mouse::Interaction::Idle),
            );
        }
        // The live terminal: the command running now, or a shell without
        // marks (ssh, bash) as a plain terminal.
        if !at_prompt {
            let share = if has_flow && !plain { 2 } else { 3 };
            body = body.push(
                container(term)
                    .padding([6, 16])
                    .width(Length::Fill)
                    .height(Length::FillPortion(share)),
            );
        } else if !has_flow {
            body = body.push(welcome());
        }
        // Pinned above the editor, whatever the flow shows.
        if let Some(ask) = self.ask_view() {
            body = body.push(ask);
        }
        let window = column![
            self.title_bar(),
            row![
                self.sidebar(),
                rule::vertical(1).style(style::hairline),
                body.push(self.editor()),
            ],
        ];
        // Always a stack, so opening the palette keeps the body's widget state.
        let mut layers = stack![window];
        if let Some(palette) = &self.palette {
            layers = layers.push(self.palette_view(palette));
        }
        guard(layers, Message::Run).into()
    }

    fn palette_view<'a>(&'a self, palette: &'a Palette) -> Element<'a, Message> {
        let input = text_input(palette.hint, &palette.query)
            .id(Id::new(PALETTE))
            .on_input(Message::Query)
            .on_submit(Message::RunSelected)
            .size(15)
            .padding([8, 4])
            .style(style::bare_input);
        let first = palette::first_shown(palette.selected);
        let shown = palette.found.iter().enumerate().skip(first);
        let rows = column(shown.take(palette::SHOWN).map(|(at, item)| {
            let picked = at == palette.selected;
            let color = if picked { style::TEXT } else { style::MUTED };
            button(text(&item.label).size(13).color(color))
                .width(Length::Fill)
                .padding([6, 10])
                .style(style::tab(picked))
                .on_press(Message::Run(item.action.clone()))
                .into()
        }))
        .spacing(2);
        let mut help = tr(
            "↑↓ choose   ↩ run   esc close",
            "↑↓ elige   ↩ ejecuta   esc cierra",
        )
        .to_owned();
        if let Some(past) = &palette.past {
            if past.pending > 0 {
                help = say!(
                    "looking for sessions…   {help}",
                    "buscando sesiones…   {help}"
                );
            } else if palette.found.is_empty() {
                help = tr("no sessions   esc close", "ninguna sesión   esc cierra").into();
            } else {
                help = say!(
                    "{} sessions   {help}",
                    "{} sesiones   {help}",
                    palette.found.len()
                );
            }
            for why in &past.failed {
                help = format!("{help}\n{why}");
            }
        }
        let card =
            container(column![input, rows, text(help).size(11).color(style::MUTED),].spacing(8))
                .padding(12)
                .width(560)
                .style(style::card(style::LINE));
        let backdrop = mouse_area(
            center(opaque(card))
                .padding(iced::Padding::default().top(90))
                .align_y(iced::Alignment::Start)
                .style(|_| container::background(Color::BLACK.scale_alpha(0.45))),
        )
        .on_press(Message::ClosePalette);
        opaque(backdrop)
    }

    /// The title bar: room for the traffic lights, and empty space that
    /// drags the window.
    fn title_bar(&self) -> Element<'_, Message> {
        let bar = row![
            mouse_area(space::horizontal().height(Length::Fill)).on_press(Message::DragWindow),
            button(text(keys(tr("⌘P actions", "⌘P acciones"))).size(style::small()))
                .padding([3, 10])
                .style(style::ghost(style::MUTED))
                .on_press(Message::Run(Action::Palette)),
        ]
        .align_y(iced::Alignment::Center)
        .padding([0, 8]);
        container(bar)
            .width(Length::Fill)
            .height(38)
            .style(style::bar)
            .into()
    }

    /// The tabs, top to bottom, as Warp's sidebar: each with its name and
    /// where it is.
    fn sidebar(&self) -> Element<'_, Message> {
        let head = row![
            text(tr("Tabs", "Pestañas"))
                .size(style::small())
                .color(style::MUTED),
            space::horizontal(),
            button(text("+").size(style::size()))
                .padding([0, 8])
                .style(style::ghost(style::MUTED))
                .on_press(Message::Run(Action::NewTab)),
        ]
        .align_y(iced::Alignment::Center)
        .padding([6, 6]);
        let mut tabs = column![].spacing(2);
        let mut over = None;
        for (at, tab) in self.tabs.iter().enumerate() {
            let group = tab.group.and_then(|id| self.group(id));
            if let Some(group) = group.filter(|g| over != Some(g.id)) {
                tabs = tabs.push(self.group_view(group));
            }
            over = tab.group;
            // The tab in front shows even in a folded group.
            if group.is_none_or(|g| !g.folded) || at == self.current {
                let inset = if group.is_some() { 10.0 } else { 0.0 };
                tabs = tabs.push(
                    container(self.tab_view(at, tab)).padding(iced::Padding::default().left(inset)),
                );
            }
        }
        container(column![head, scrollable(tabs).height(Length::Fill)].spacing(4))
            .padding([4, 8])
            .width(230)
            .height(Length::Fill)
            .style(style::sidebar)
            .into()
    }

    /// The name being typed for `what`, if it is that one's turn.
    fn rename_view(&self, what: Named) -> Option<Element<'_, Message>> {
        let renaming = self.renaming.as_ref().filter(|r| r.what == what)?;
        let input = text_input(tr("name", "nombre"), &renaming.name)
            .id(Id::new(RENAME))
            .on_input(Message::Name)
            .on_submit(Message::Named(true))
            .size(style::small() + 1.0)
            .padding([6, 8]);
        Some(input.into())
    }

    /// A group's header: a click folds it, a right click lists what can be
    /// done with it.
    fn group_view<'a>(&'a self, group: &'a Group) -> Element<'a, Message> {
        if let Some(input) = self.rename_view(Named::Group(group.id)) {
            return input;
        }
        let inside = || self.tabs.iter().filter(|t| t.group == Some(group.id));
        // A folded group still says that an agent in it needs something.
        let mark = if !group.folded {
            None
        } else if inside().any(|t| !t.chat.asking.is_empty()) {
            Some(tr("✦ needs permission", "✦ pide permiso").to_owned())
        } else if inside().any(|t| t.chat.busy) {
            Some(tr("✦ working…", "✦ trabajando…").to_owned())
        } else {
            Some(inside().count().to_string())
        };
        let part = |label: String| text(label).size(style::small()).color(style::MUTED);
        let label = row![
            part(if group.folded { "▸" } else { "▾" }.into()),
            text(&group.name).size(style::small()).width(Length::Fill),
        ]
        .push(mark.map(part))
        .spacing(6);
        let header = button(label)
            .width(Length::Fill)
            .padding([5, 6])
            .style(style::tab(false))
            .on_press(Message::Run(Action::Fold(group.id)));
        mouse_area(header)
            .on_right_press(Message::GroupMenu(group.id))
            .into()
    }

    fn tab_view<'a>(&'a self, at: usize, tab: &'a Tab) -> Element<'a, Message> {
        if let Some(input) = self.rename_view(Named::Tab(tab.term.id)) {
            return input;
        }
        let active = at == self.current;
        let (where_, color) = match (&tab.target, &tab.cwd) {
            _ if !tab.chat.asking.is_empty() => (
                tr("✦ needs permission", "✦ pide permiso").to_owned(),
                style::AGENT,
            ),
            _ if tab.chat.busy => (tr("✦ working…", "✦ trabajando…").to_owned(), style::AGENT),
            _ if tab.phase == Phase::Running && !tab.shown => {
                (tr("● running", "● ejecutando").to_owned(), style::ACCENT)
            }
            (Target::Ssh(host), _) if tab.name.is_some() => (format!("ssh {host}"), style::MUTED),
            (Target::Ssh(_), _) => ("ssh".to_owned(), style::MUTED),
            (Target::Local, Some(cwd)) => (attach::tail(&tilde(cwd, &self.home), 30), style::MUTED),
            (Target::Local, None) => ("local".to_owned(), style::MUTED),
        };
        let key = if at < 9 {
            keys(&format!("⌘{}", at + 1))
        } else {
            String::new()
        };
        let label = column![
            row![
                text(self.tab_title(tab))
                    .size(style::small() + 1.0)
                    .font(style::mono())
                    .width(Length::Fill),
                text(key).size(style::small()).color(style::MUTED),
            ],
            text(where_).size(style::small() - 1.0).color(color),
        ]
        .spacing(2);
        let press = button(label)
            .width(Length::Fill)
            .padding([6, 10])
            .style(style::tab(active))
            .on_press(Message::TabPressed(at));
        mouse_area(press)
            .on_right_press(Message::TabMenu(at))
            .into()
    }

    /// A tab's name: the one the user gave it, else its host over SSH or the
    /// folder its shell is in.
    fn tab_title(&self, tab: &Tab) -> String {
        if let Some(name) = &tab.name {
            return name.clone();
        }
        match (&tab.target, &tab.cwd) {
            (Target::Ssh(host), _) => host.clone(),
            (Target::Local, Some(cwd)) => {
                let path = tilde(cwd, &self.home);
                path.rsplit('/').next().unwrap_or(&path).to_owned()
            }
            (Target::Local, None) => "local".into(),
        }
    }

    /// The tab's blocks and the agent's entries, in the order they came;
    /// `None` when there is nothing to show yet.
    fn flow<'a>(&'a self, tab: Option<&'a Tab>) -> Option<Element<'a, Message>> {
        let since = tab.map_or(0, |t| t.since);
        let feed = tab
            .map(|t| t.chat.feed.entries.as_slice())
            .unwrap_or_default();
        let entries = match feed.get(since..) {
            Some(entries) if self.show_agent => entries,
            _ => &[],
        };
        let blocks = tab.map_or(&[][..], |t| t.blocks.as_slice());
        let anchors = blocks.iter().map(|(after, _)| after.saturating_sub(since));
        let segments = flow::interleave(anchors, entries.len());
        if segments.is_empty() {
            return None;
        }
        let first = tab.map_or(0, |t| t.finished - blocks.len() as u64);
        let id = tab.map(|t| t.term.id);
        let items = segments.into_iter().map(|segment| match segment {
            // Built once per run of blocks, not on every streamed chunk.
            Segment::Blocks(range) => {
                let seqs = first + range.start as u64..first + range.end as u64;
                let run = &blocks[range];
                let home = &self.home;
                lazy((id, seqs.clone()), move |_| {
                    column(
                        seqs.clone()
                            .zip(run)
                            .map(|(seq, (_, b))| block_card(seq, b, home)),
                    )
                })
                .into()
            }
            Segment::Entry(at) => container(card(since + at, &entries[at]))
                .padding([6, 16])
                .into(),
        });
        // A lazy hints Shrink: a column of only block runs needs its width set.
        Some(column(items).width(Length::Fill).into())
    }

    /// The agent's pending permission request, if any.
    fn ask_view(&self) -> Option<Element<'_, Message>> {
        let (ask, _) = self.chat()?.asking.front()?;
        let mut options = row![].spacing(6);
        for (id, label) in &ask.options {
            options = options.push(
                button(text(label).size(12))
                    .padding([4, 12])
                    .on_press(Message::Answer(Some(id.clone()))),
            );
        }
        Some(
            container(
                column![
                    text(say!("Allow {}?", "¿Permitir {}?", ask.title)).size(13),
                    options
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .style(style::card(style::WARN))
            .into(),
        )
    }

    /// Who the agent is and where it runs, with a way to start afresh.
    fn session_chip(&self) -> Element<'_, Message> {
        let chat = self.chat();
        let saved = chat.and_then(|c| c.saved.as_ref());
        let (who, color) = match (chat.and_then(|c| c.session.as_ref()), saved) {
            (Some(s), _) => (
                format!(
                    "{} · {}",
                    s.profile
                        .as_deref()
                        .unwrap_or(tr("starting…", "arrancando…")),
                    s.target
                ),
                style::AGENT,
            ),
            (None, Some(s)) => (
                say!(
                    "{} · resumes when you type",
                    "{} · se retoma al escribir",
                    s.profile
                ),
                style::MUTED,
            ),
            (None, None) => (
                say!(
                    "{} · new conversation",
                    "{} · conversación nueva",
                    self.account()
                ),
                style::MUTED,
            ),
        };
        row![
            button(
                container(text(format!("{who} ▾")).size(style::small()))
                    .padding([1, 8])
                    .style(style::chip(color)),
            )
            .padding(0)
            .style(style::ghost(color))
            .on_press(Message::Run(Action::Accounts)),
            button(text(tr("sessions", "sesiones")).size(style::small()))
                .padding([1, 6])
                .style(style::ghost(style::MUTED))
                .on_press(Message::Run(Action::Past)),
            button(text(tr("new session", "nueva sesión")).size(style::small()))
                .padding([1, 6])
                .style(style::ghost(style::MUTED))
                .on_press(Message::Run(Action::NewSession)),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .into()
    }

    fn editor(&self) -> Element<'_, Message> {
        let (label, color, hint) = match self.mode {
            Mode::Shell => (
                "❯ terminal",
                style::ACCENT,
                tr(
                    "command for the current tab",
                    "comando para la pestaña actual",
                ),
            ),
            Mode::Agent if self.busy() => (
                tr("✦ agent", "✦ agente"),
                style::AGENT,
                tr("working…", "trabajando…"),
            ),
            Mode::Agent => (
                tr("✦ agent", "✦ agente"),
                style::AGENT,
                tr(
                    "ask for something, /team <task> or /switch <profile>",
                    "pide algo, /team <tarea> o /switch <perfil>",
                ),
            ),
        };
        let chip = button(text(label).size(style::small()).color(color))
            .padding([3, 10])
            .style(style::ghost(color))
            .on_press(Message::Run(Action::ToggleMode));
        // Enter sends, Shift+Enter breaks the line; in terminal mode Up on
        // the first line and Down on the last browse the history.
        let cursor = self.prompt.cursor().position.line;
        let (first, last) = (cursor == 0, cursor + 1 >= self.prompt.line_count());
        let shell = self.mode == Mode::Shell;
        let locked = self.locked();
        let menu = self.menu();
        let listing = menu.is_some();
        let suggestion = self.suggestion();
        let suggests = suggestion.is_some();
        let mut input = text_editor(&self.prompt)
            .id(Id::new(EDITOR))
            .placeholder(hint)
            .on_action(Message::Edit)
            .size(style::size())
            .padding([6, 4])
            .max_height(style::size() * 10.0)
            .style(style::bare_editor)
            .key_binding(move |press| {
                use iced::keyboard::{Key, key::Named};
                let focused = matches!(press.status, text_editor::Status::Focused { .. });
                let custom = |message| Some(text_editor::Binding::Custom(message));
                let held = press.modifiers;
                match press.key.as_ref() {
                    Key::Named(Named::Tab) if focused && shell => {
                        custom(Message::Complete(held.shift()))
                    }
                    Key::Named(Named::ArrowUp) if focused && listing => {
                        custom(Message::MenuStep(false))
                    }
                    Key::Named(Named::ArrowDown) if focused && listing => {
                        custom(Message::MenuStep(true))
                    }
                    Key::Named(Named::Enter) if focused && listing && !held.shift() => {
                        custom(Message::MenuTake(None))
                    }
                    Key::Named(Named::Escape) if focused && listing => custom(Message::MenuClose),
                    Key::Named(Named::ArrowRight) if focused && suggests && !held.shift() => {
                        custom(Message::Suggested(!held.alt()))
                    }
                    Key::Named(Named::End) if focused && suggests && !held.shift() => {
                        custom(Message::Suggested(true))
                    }
                    Key::Character("e" | "f") if focused && suggests && held.control() => {
                        custom(Message::Suggested(true))
                    }
                    Key::Named(Named::Enter) if focused && !press.modifiers.shift() => {
                        (!locked).then_some(text_editor::Binding::Custom(Message::Send))
                    }
                    Key::Named(Named::ArrowUp) if focused && shell && first => {
                        Some(text_editor::Binding::Custom(Message::History(true)))
                    }
                    Key::Named(Named::ArrowDown) if focused && shell && last => {
                        Some(text_editor::Binding::Custom(Message::History(false)))
                    }
                    _ => text_editor::Binding::from_key_press(press),
                }
            });
        if shell {
            input = input.font(style::mono());
        }
        let tab = self.tabs.get(self.current);
        let attached = tab.and_then(|t| t.attached.as_ref()).map(|attached| {
            let part = |s| text(s).size(11).color(style::AGENT);
            button(row![part("📎"), part(&attached.label), part("✕")].spacing(6))
                .padding([2, 8])
                .style(style::ghost(style::AGENT))
                .on_press(Message::Detach)
        });
        let line = row![chip]
            .push(attached)
            .push(self.suggesting(input.into(), suggestion))
            .spacing(8)
            .align_y(iced::Alignment::Center);
        // Where the next command runs, as Warp shows it under its input.
        let context = |label: String, color: Color| {
            container(text(label).size(style::small()).font(style::mono()))
                .padding([1, 8])
                .style(style::chip(color))
        };
        let mut status = row![].spacing(6).align_y(iced::Alignment::Center);
        if let Some(tab) = tab {
            let place = match (&tab.target, &tab.cwd) {
                (Target::Local, Some(cwd)) => tilde(cwd, &self.home),
                (target, _) => target.to_string(),
            };
            status = status.push(context(place, style::MUTED));
            if let Some(branch) = &tab.branch {
                status = status.push(context(branch.clone(), style::OK));
            }
        }
        status = status.push(space::horizontal()).push(self.session_chip());
        column![
            rule::horizontal(1).style(style::hairline),
            // The list has its place even when empty: the editor would lose
            // the focus if it moved in the column.
            column![
                column![].push(menu.map(menu_view)),
                column![line, status].spacing(6),
            ]
            .padding([8, 16]),
        ]
        .into()
    }

    /// The editor's `input` with the suggestion in grey after its text.
    fn suggesting<'a>(
        &'a self,
        input: Element<'a, Message>,
        suggestion: Option<&'a str>,
    ) -> Element<'a, Message> {
        let line = self.typed().map(|(line, _)| line).unwrap_or_default();
        let ghost = suggestion.map(|rest| {
            // The typed text again, unseen, puts the rest where it goes.
            let words: iced::widget::text::Rich<'_, (), Message> = rich_text![
                span(line).color(Color::TRANSPARENT),
                span(rest).color(style::MUTED.scale_alpha(0.7)),
            ]
            .font(style::mono())
            .size(style::size())
            .wrapping(iced::widget::text::Wrapping::None);
            container(words).padding([6, 4]).clip(true)
        });
        // Always a stack, so a suggestion coming or going keeps the focus.
        stack![input].push(ghost).into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let terms = self
            .tabs
            .iter()
            .map(|t| t.term.subscription().map(Message::Terminal));
        let drops = iced::event::listen_with(|event, _, _| match event {
            iced::Event::Window(window::Event::FileDropped(path)) => Some(Message::Dropped(path)),
            iced::Event::Window(window::Event::Resized(size)) => Some(Message::Resized(size)),
            iced::Event::Window(window::Event::CloseRequested) => Some(Message::CloseWindow),
            _ => None,
        });
        let unnamed = self.renaming.as_ref().map(|_| {
            iced::event::listen_with(|event, _, _| {
                use iced::keyboard::{Event, Key, key::Named};
                let escape = matches!(
                    event,
                    iced::Event::Keyboard(Event::KeyPressed {
                        key: Key::Named(Named::Escape),
                        ..
                    })
                );
                escape.then_some(Message::Named(false))
            })
        });
        // Escape and the arrows only matter while the palette is open.
        let escape = self.palette.as_ref().map(|_| {
            iced::event::listen_with(|event, _, _| {
                use iced::keyboard::{Event, Key, key::Named};
                match event {
                    iced::Event::Keyboard(Event::KeyPressed {
                        key: Key::Named(named),
                        ..
                    }) => match named {
                        Named::Escape => Some(Message::ClosePalette),
                        Named::ArrowDown => Some(Message::Step(true)),
                        Named::ArrowUp => Some(Message::Step(false)),
                        _ => None,
                    },
                    _ => None,
                }
            })
        });
        Subscription::batch(terms.chain(escape).chain(unnamed).chain([drops]))
    }
}

/// The completion list, above the editor's line.
fn menu_view(menu: &Menu) -> Element<'_, Message> {
    let items = &menu.found.items;
    let first = palette::first_shown(menu.selected);
    let rows = items.iter().enumerate().skip(first).take(palette::SHOWN);
    let rows = column(rows.map(|(at, item)| {
        let picked = at == menu.selected;
        let color = if picked { style::TEXT } else { style::MUTED };
        let label = text(&item.label)
            .size(style::small())
            .font(style::mono())
            .color(color)
            .wrapping(iced::widget::text::Wrapping::None);
        button(label)
            .width(Length::Fill)
            .padding([3, 10])
            .style(style::tab(picked))
            .on_press(Message::MenuTake(Some(at)))
            .into()
    }));
    let help = say!(
        "{} of {}   ⇥ ↑↓ choose   ↩ complete   esc close",
        "{} de {}   ⇥ ↑↓ elige   ↩ completa   esc cierra",
        menu.selected + 1,
        items.len()
    );
    column![rows, text(help).size(11).color(style::MUTED)]
        .spacing(4)
        .padding(iced::Padding::default().bottom(6))
        .into()
}

/// `at` is the entry's place in the feed.
fn card(at: usize, entry: &Entry) -> Element<'_, Message> {
    match entry {
        Entry::Helper(helper) => helper_card(at, helper),
        // What the user asked: the agent's colour marks it in the flow.
        Entry::User(t) => container(
            row![
                text("✦").size(style::size()).color(style::AGENT),
                text(t).size(style::size()).width(Length::Fill),
            ]
            .spacing(10),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .style(style::card(style::AGENT.scale_alpha(0.35)))
        .into(),
        Entry::Agent(reply) => {
            container(markdown::view(reply.items(), style::reply()).map(Message::Link))
                .padding([2, 12])
                .width(Length::Fill)
                .into()
        }
        Entry::Tool { title, status, .. } => {
            let color = match status.as_str() {
                "completed" => style::OK,
                "failed" => style::FAIL,
                _ => style::WARN,
            };
            container(
                row![
                    text("⚙").size(style::small()).color(style::MUTED),
                    text(title)
                        .size(style::small())
                        .font(style::mono())
                        .width(Length::Fill),
                    container(text(status).size(style::small()))
                        .padding([0, 6])
                        .style(style::chip(color)),
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            )
            .padding([6, 12])
            .width(Length::Fill)
            .style(style::card(style::LINE))
            .into()
        }
        Entry::Notice(t) => text(format!("· {t}"))
            .size(style::small())
            .color(style::MUTED)
            .into(),
    }
}

/// Another agent working for this one: who, on what, and how it went.
fn helper_card(at: usize, helper: &Helper) -> Element<'_, Message> {
    let (color, status) = match &helper.state {
        HelperState::Working(_) => (style::WARN, tr("working", "trabajando")),
        HelperState::Done(_) => (style::OK, tr("done", "listo")),
        HelperState::Failed(_) => (style::FAIL, tr("no result", "sin resultado")),
    };
    let small = |label, message| {
        button(text(label).size(style::small()))
            .padding([0, 6])
            .style(style::ghost(style::MUTED))
            .on_press(message)
    };
    let working = matches!(helper.state, HelperState::Working(_));
    let first_line = helper.task.lines().next().unwrap_or_default();
    let head = row![
        text("◆").size(style::small()).color(style::AGENT),
        text(&helper.to)
            .size(style::small())
            .font(style::mono_bold()),
        text(attach::head(first_line, 90))
            .size(style::small())
            .color(style::MUTED)
            .width(Length::Fill),
        container(text(status).size(style::small()))
            .padding([0, 6])
            .style(style::chip(color)),
        small(
            if helper.open {
                tr("less", "menos")
            } else {
                tr("view", "ver")
            },
            Message::HelperOpen(at)
        ),
    ]
    .push(working.then(|| small(tr("stop", "parar"), Message::HelperStop(helper.id))))
    .spacing(8)
    .align_y(iced::Alignment::Center);
    let line = |t: &str| text(t.to_owned()).size(style::small()).color(style::MUTED);
    let mut body = column![head].spacing(6);
    if helper.open {
        body = body.push(line(&helper.task));
    }
    body = match &helper.state {
        HelperState::Working(step) if step.is_empty() => body,
        HelperState::Working(step) => body.push(line(step)),
        HelperState::Failed(why) => body.push(line(why)),
        HelperState::Done(reply) if helper.open => {
            body.push(markdown::view(reply.items(), style::reply()).map(Message::Link))
        }
        HelperState::Done(_) => body,
    };
    container(body)
        .padding([6, 12])
        .width(Length::Fill)
        .style(style::card(style::AGENT.scale_alpha(0.35)))
        .into()
}

/// A finished command, Warp-style: where and how long it ran, its line,
/// what it printed; its actions show on hover.
fn block_card(seq: u64, block: &Block, home: &Path) -> Element<'static, Message> {
    let small = |label: String, color: Color| text(label).size(style::small()).color(color);
    let mut meta = row![].spacing(12).align_y(iced::Alignment::Center);
    if block.command.is_empty() {
        // Output outside any command (.zshrc, job notices) has no line or code.
        meta = meta.push(small(attach::label(block).to_owned(), style::MUTED));
    }
    if let Some(cwd) = &block.cwd {
        meta = meta.push(small(tilde(cwd, home), style::MUTED));
    }
    if let Some(branch) = &block.branch {
        meta = meta.push(small(branch.clone(), style::OK.scale_alpha(0.8)));
    }
    meta = meta.push(space::horizontal());
    // An instant command says nothing about how long it took.
    if let Some(took) = block.took.filter(|t| t.as_millis() >= 100) {
        meta = meta.push(small(attach::took(took), style::MUTED));
    }
    let failed = block.exit.is_some_and(|code| code != 0);
    if let Some(code) = block.exit.filter(|_| failed) {
        meta = meta.push(
            container(text(code.to_string()).size(style::small()))
                .padding([0, 6])
                .style(style::chip(style::FAIL)),
        );
    }
    let mut body = column![meta].spacing(4);
    if !block.command.is_empty() {
        body = body.push(
            text(block.command.clone())
                .size(style::size())
                .font(style::mono_bold()),
        );
    }
    if let Some(note) = block.omitted_note() {
        body = body.push(small(note, style::MUTED));
    }
    // An empty line still takes a line's height.
    let blank = [Run {
        text: " ".into(),
        fg: Ansi::Named(NamedColor::Foreground),
        bold: false,
    }];
    for line in &block.lines {
        let runs = if line.is_empty() { &blank[..] } else { line };
        let spans = runs.iter().map(|run| {
            span(run.text.clone())
                .color(style::ansi(run.fg))
                .font(if run.bold {
                    style::mono_bold()
                } else {
                    style::mono()
                })
        });
        body = body.push(
            rich_text::<(), _, _, _>(spans.collect::<Vec<_>>())
                .size(style::size())
                .font(style::mono()),
        );
    }
    let base = container(body)
        .padding([10, 16])
        .width(Length::Fill)
        .style(style::block(failed));
    let action = |label: &'static str, action| {
        button(text(label).size(style::small()).color(style::TEXT))
            .padding([2, 8])
            .style(style::ghost(style::TEXT))
            .on_press(Message::Block(seq, action))
    };
    let mut actions = row![action(tr("copy", "copiar"), BlockAction::Copy)].spacing(2);
    if !block.command.is_empty() {
        actions = actions
            .push(action(tr("edit", "editar"), BlockAction::Edit))
            .push(action(tr("rerun", "repetir"), BlockAction::Rerun));
    }
    actions = actions.push(action(tr("ask", "preguntar"), BlockAction::Ask));
    let top = container(container(actions).padding(2).style(style::floating))
        .width(Length::Fill)
        .align_x(iced::Alignment::End)
        .padding([6, 12]);
    column![rule::horizontal(1).style(style::hairline), hover(base, top)].into()
}

/// What an empty tab shows: the app's name and its keys.
fn welcome() -> Element<'static, Message> {
    let key = |held: &'static str, what: &'static str| {
        row![
            text(keys(held))
                .size(style::small())
                .font(style::mono())
                .color(style::ACCENT)
                .width(if cfg!(target_os = "macos") { 80 } else { 210 }),
            text(what).size(style::small()).color(style::MUTED),
        ]
        .spacing(12)
    };
    center(
        column![
            text("HConsole")
                .size(style::size() + 12.0)
                .font(style::mono_bold()),
            text(concat!(
                "beta ",
                env!("CARGO_PKG_VERSION"),
                " · claude · codex · grok"
            ))
            .size(style::small())
            .color(style::MUTED),
            space::vertical().height(16),
            // Left-aligned in its own column, so keys and words line up.
            column![
                key(
                    "⌘I",
                    tr(
                        "agent or terminal in the editor",
                        "agente o terminal en el editor"
                    )
                ),
                key(
                    "⇥  →  /",
                    tr(
                        "in the terminal: complete, suggestion, most used",
                        "en la terminal: completar, sugerencia, más usados"
                    )
                ),
                key("⌘P", tr("actions, ssh <host>", "acciones, ssh <host>")),
                key(
                    "⌘T  ⌘W",
                    tr("open and close a tab", "abrir y cerrar pestaña")
                ),
                key("⌘1-9", tr("go to a tab", "ir a una pestaña")),
                key(
                    "⌘G",
                    tr("the tab's name and group", "nombre y grupo de la pestaña")
                ),
                key(
                    "⌘J",
                    tr("show or hide the agent", "mostrar u ocultar al agente")
                ),
                key("⌘E", tr("show the live terminal", "ver la terminal viva")),
                key("⌘K", tr("clear the tab", "limpiar la pestaña")),
                key(
                    "⌘U",
                    tr(
                        "choose or add an agent account",
                        "elegir o añadir cuenta del agente"
                    )
                ),
                key(
                    "⌘Y",
                    tr("past agent sessions", "sesiones pasadas del agente")
                ),
            ]
            .spacing(6),
        ]
        .spacing(6)
        .align_x(iced::Alignment::Center),
    )
    .into()
}

/// `message`, once `delay` has passed.
fn after(delay: std::time::Duration, message: Message) -> Task<Message> {
    let (done, wait) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let _ = done.send(());
    });
    Task::future(async move {
        let _ = wait.await;
        message
    })
}

/// A binary built next to this one.
fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}
