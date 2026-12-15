//! The orinoco-term window: tabs on top, the terminal, the agent's cards
//! below it and one editor at the bottom that types into the terminal or
//! talks to the agent (⌘I switches). `/cambiar <perfil>` moves the session.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use app::action::Action;
use app::agent::{self, Ask, Command, Note, Reply, Settings};
use app::attach;
use app::editor::{self, Mode, Submit};
use app::feed::{Entry, Feed};
use app::guard::guard;
use app::palette::{self, Item};
use app::setup::{Target, host_session_vars, load_config, tab_command};
use app::shell;
use app::style;
use config::Config;
use harness::launch::{Dirs, Remote, installed_adapters};
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::widget::{
    Id, button, center, column, container, lazy, markdown, mouse_area, opaque, operation,
    rich_text, row, scrollable, space, span, stack, text, text_input,
};
use iced::{Color, Element, Length, Size, Subscription, Task, window};
use iced_term::blocks::{Ansi, Block, NamedColor, Phase, Run};

const EDITOR: &str = "editor";
const PALETTE: &str = "palette";
/// Where the app keeps its own files, under the user's home.
const STATE: &str = ".local/state/orinoco-term";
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
/// The most blocks a tab keeps; older ones are dropped.
const MAX_BLOCKS: usize = 200;

fn main() -> iced::Result {
    for name in host_session_vars(std::env::vars().map(|(name, _)| name)) {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::remove_var(name) };
    }
    // Opened from the Finder there is no TERM: less and vim would complain.
    iced_term::setup_env();
    iced::application(App::new, App::update, App::view)
        .title("orinoco-term")
        .window_size(Size {
            width: 1400.0,
            height: 860.0,
        })
        .subscription(App::subscription)
        .theme(|_: &App| style::theme())
        .run()
}

struct Tab {
    target: Target,
    term: iced_term::Terminal,
    /// Commands the shell finished, oldest first.
    blocks: Vec<Block>,
    /// Blocks finished so far, dropped ones included: redraws the cards
    /// only when it changes.
    finished: u64,
    /// At the prompt the live terminal hides and the editor takes input.
    phase: Phase,
    /// The shell's working directory, shown in the editor.
    cwd: Option<String>,
    /// A line was sent at the prompt and no mark has answered yet.
    awaiting: bool,
    /// No mark answered in time: zsh waits on input (`quote>`), so the live
    /// terminal shows until the next mark.
    waiting: bool,
    /// The user asked to see the live terminal (⌘E).
    shown: bool,
}

impl Tab {
    /// At the prompt the editor is the input and the live terminal hides.
    fn hides_terminal(&self) -> bool {
        self.phase == Phase::Prompt && !self.waiting && !self.shown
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
    current: usize,
    /// The terminal area's size, as the view last reported it.
    term_size: Option<iced::Size>,
    next_id: u64,
    feed: Feed,
    prompt: String,
    /// A block handed to the agent with the next prompt: its label, then
    /// its text as context.
    attached: Option<(String, String)>,
    /// Where agent threads send their notes, tagged with their generation.
    notify: UnboundedSender<(u64, Note)>,
    session: Option<Session>,
    /// Sessions started so far: notes from an older one are dropped.
    generation: u64,
    /// Permission requests waiting for the user, oldest first.
    asking: VecDeque<(Ask, Reply)>,
    busy: bool,
    mode: Mode,
    /// Whether the agent's cards are shown under the terminal.
    show_agent: bool,
    palette: Option<Palette>,
}

/// The open command palette: what is typed and what it can run.
struct Palette {
    query: String,
    items: Vec<Item>,
    /// What `query` matches, searched when it changes rather than per frame.
    found: Vec<Item>,
}

/// A running agent session and what it is pinned to.
struct Session {
    commands: Sender<Command>,
    target: Target,
    /// The active profile, once the session is up.
    profile: Option<String>,
}

#[derive(Debug, Clone)]
enum Message {
    Terminal(iced_term::Event),
    Prompt(String),
    /// A line sent at the prompt had time to get its mark.
    CheckSent(u64),
    /// A click on the block cards: typing goes back to where it belongs.
    Focus,
    /// A button on block `seq` of the current tab.
    Block(u64, BlockAction),
    /// Drop the block attached to the next prompt.
    Detach,
    Send,
    Agent(u64, Note),
    Answer(Option<String>),
    Link(markdown::Uri),
    Query(String),
    Run(Action),
    RunFirst,
    ClosePalette,
}

impl App {
    fn new() -> (Self, Task<Message>) {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        let mut feed = Feed::default();
        let config =
            load_config(&home.join(".config/orinoco-term/config.toml")).unwrap_or_else(|e| {
                feed.notice(format!("config: {e}"));
                Config::default()
            });
        let hooks = shell::install(&home.join(STATE))
            .map_err(|e| feed.notice(format!("bloques sin marcas de zsh: {e}")))
            .ok();
        let (notify, notes) = unbounded();
        let show_agent = !feed.entries.is_empty();
        let mut app = Self {
            shell: std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()),
            hooks,
            user_zdotdir: std::env::var("ZDOTDIR").ok(),
            home,
            config,
            tabs: Vec::new(),
            current: 0,
            term_size: None,
            next_id: 0,
            feed,
            prompt: String::new(),
            attached: None,
            notify,
            session: None,
            generation: 0,
            asking: VecDeque::new(),
            busy: false,
            mode: Mode::default(),
            show_agent,
            palette: None,
        };
        app.open(Target::Local);
        let notes = Task::run(notes, |(generation, note)| Message::Agent(generation, note));
        (app, Task::batch([notes, operation::focus(Id::new(EDITOR))]))
    }

    fn open(&mut self, target: Target) {
        let (program, args) = tab_command(&target, &self.shell);
        let env = self
            .hooks
            .as_deref()
            .map(|hooks| shell::env(&target, &self.shell, hooks, self.user_zdotdir.clone()))
            .unwrap_or_default();
        let settings = iced_term::settings::Settings {
            backend: iced_term::settings::BackendSettings {
                // Only a shell given the hooks prints marks worth recording.
                marks: !env.is_empty(),
                env,
                program,
                args,
                working_directory: Some(self.home.clone()),
            },
            font: iced_term::settings::FontSettings {
                size: 13.0,
                font_type: style::MONO,
                ..Default::default()
            },
            theme: iced_term::settings::ThemeSettings::new(Box::new(style::terminal_palette())),
        };
        match iced_term::Terminal::new(self.next_id, settings) {
            Ok(term) => {
                self.next_id += 1;
                self.tabs.push(Tab {
                    target,
                    term,
                    blocks: Vec::new(),
                    finished: 0,
                    phase: Phase::Unknown,
                    cwd: None,
                    awaiting: false,
                    waiting: false,
                    shown: false,
                });
                self.select(self.tabs.len() - 1);
            }
            Err(e) => self.notice(format!("terminal: {e}")),
        }
    }

    /// Shows tab `at`, sized to the terminal area. The view only reports a
    /// size when it changes, so a tab shown after the first would keep
    /// iced_term's 80x50 px start size (2x10 cells) without this.
    fn select(&mut self, at: usize) {
        if at != self.current {
            // An attached block belongs to the tab it came from.
            self.attached = None;
        }
        self.current = at;
        if let (Some(size), Some(tab)) = (self.term_size, self.tabs.get_mut(at)) {
            tab.term.handle(iced_term::Command::ProxyToBackend(
                iced_term::BackendCommand::Resize(Some(size), None),
            ));
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Terminal(iced_term::Event::BackendCall(id, cmd)) => {
                let Some(at) = self.tabs.iter().position(|t| t.term.id == id) else {
                    return Task::none();
                };
                if let iced_term::BackendCommand::Resize(Some(size), _) = &cmd {
                    self.term_size = Some(*size);
                }
                let tab = &mut self.tabs[at];
                let action = tab.term.handle(iced_term::Command::ProxyToBackend(cmd));
                let state = tab.term.take_shell_state();
                tab.finished += state.blocks.len() as u64;
                tab.blocks.extend(state.blocks);
                let excess = tab.blocks.len().saturating_sub(MAX_BLOCKS);
                tab.blocks.drain(..excess);
                tab.cwd = state.cwd.or(tab.cwd.take());
                tab.phase = state.phase;
                let marked = state.marked;
                if marked {
                    tab.awaiting = false;
                    tab.waiting = false;
                }
                if let iced_term::actions::Action::Shutdown = action {
                    return self.close_tab(at);
                }
                if at == self.current && marked {
                    return self.focus_input();
                }
            }
            Message::Prompt(prompt) => self.prompt = prompt,
            Message::Focus => return self.focus_input(),
            Message::Block(seq, action) => return self.on_block(seq, action),
            Message::Detach => self.attached = None,
            Message::Send => return self.send(),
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
                if generation == self.generation {
                    self.on_note(note);
                }
            }
            Message::Answer(choice) => {
                if let Some((_, reply)) = self.asking.pop_front() {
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
                    palette.found = palette::search(&palette.items, &query);
                    palette.query = query;
                }
            }
            Message::RunFirst => {
                let first = self.palette.as_mut().and_then(|p| p.found.drain(..).next());
                if let Some(item) = first {
                    return self.run(item.action);
                }
            }
            Message::Run(action) => return self.run(action),
            Message::ClosePalette => return self.close_palette(),
        }
        Task::none()
    }

    fn new_session(&mut self) {
        self.session = None;
        self.asking.clear();
        self.busy = false;
        self.feed.notice("nueva sesión");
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
        self.palette = Some(Palette {
            query: String::new(),
            found: items.clone(),
            items,
        });
        operation::focus(Id::new(PALETTE))
    }

    fn close_palette(&mut self) -> Task<Message> {
        self.palette = None;
        operation::focus(Id::new(EDITOR))
    }

    /// Runs what a shortcut, the palette or a button asked for.
    fn run(&mut self, action: Action) -> Task<Message> {
        if action == Action::Palette && self.palette.is_none() {
            return self.open_palette();
        }
        // Anything else, the palette's toggle included, closes it.
        self.palette = None;
        match action {
            Action::NewTab => self.open(Target::Local),
            Action::CloseTab => return self.close_tab(self.current),
            Action::Tab(at) if at < self.tabs.len() => self.select(at),
            Action::Ssh(host) => self.open(Target::Ssh(host)),
            Action::Profile(profile) => self.switch(profile),
            Action::NewSession => self.new_session(),
            Action::ToggleAgent => self.show_agent = !self.show_agent,
            Action::ToggleMode => {
                self.mode = self.mode.toggled();
                if self.mode == Mode::Shell {
                    self.attached = None;
                }
            }
            Action::ShowTerminal => {
                if let Some(tab) = self.tabs.get_mut(self.current) {
                    tab.shown = !tab.shown;
                }
            }
            Action::Tab(_) | Action::Palette => {}
        }
        self.focus_input()
    }

    /// Typing follows the shell: the editor at the prompt, the terminal
    /// while a command runs (Ctrl-C, passwords) or when it shows anyway.
    fn focus_input(&self) -> Task<Message> {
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
            self.tabs.remove(at);
        }
        if self.tabs.is_empty() {
            return window::latest().and_then(window::close);
        }
        self.select(self.current.min(self.tabs.len() - 1));
        Task::none()
    }

    /// A notice the user must see, so the agent area opens to show it.
    fn notice(&mut self, text: impl Into<String>) {
        self.feed.notice(text);
        self.show_agent = true;
    }

    /// Whether the agent is busy, so the editor's agent mode waits.
    fn locked(&self) -> bool {
        self.mode == Mode::Agent && self.busy
    }

    fn switch(&mut self, profile: String) {
        if self.busy {
            self.notice("el agente está ocupado: cambia cuando termine");
            return;
        }
        self.feed.user(&format!("/cambiar {profile}"));
        self.ask(Command::Switch(profile));
    }

    fn send(&mut self) -> Task<Message> {
        if self.locked() {
            return Task::none();
        }
        let line = std::mem::take(&mut self.prompt);
        let submitted = match editor::submit(self.mode, &line) {
            // A block alone is a question too: the default one.
            Submit::Nothing if self.mode == Mode::Agent && self.attached.is_some() => {
                Submit::Prompt(String::new())
            }
            submitted => submitted,
        };
        let command = match submitted {
            Submit::Shell(bytes) => return self.type_line(bytes),
            Submit::Nothing => return Task::none(),
            Submit::Prompt(text) => match self.attached.take() {
                Some((label, context)) => {
                    let shown = if text.is_empty() {
                        attach::DEFAULT_QUESTION
                    } else {
                        &text
                    };
                    self.feed.user(&format!("📎 {label} · {shown}"));
                    Command::Prompt(attach::prompt(&context, &text))
                }
                None => {
                    self.feed.user(&text);
                    Command::Prompt(text)
                }
            },
            Submit::Switch(profile) => {
                self.switch(profile);
                return Task::none();
            }
        };
        self.ask(command);
        Task::none()
    }

    /// Types `bytes` into the current tab's shell, as if at its prompt.
    fn type_line(&mut self, bytes: Vec<u8>) -> Task<Message> {
        let Some(tab) = self.tabs.get_mut(self.current) else {
            return Task::none();
        };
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

    /// Runs a block card's button.
    fn on_block(&mut self, seq: u64, action: BlockAction) -> Task<Message> {
        let Some(tab) = self.tabs.get(self.current) else {
            return Task::none();
        };
        let first = tab.finished - tab.blocks.len() as u64;
        let Some(block) = seq
            .checked_sub(first)
            .and_then(|at| tab.blocks.get(at as usize))
        else {
            return Task::none();
        };
        match action {
            BlockAction::Copy => iced::clipboard::write(match block.omitted {
                0 => block.output(),
                n => format!("… {n} líneas antes\n{}", block.output()),
            }),
            BlockAction::Edit => {
                self.prompt = block.command.clone();
                self.mode = Mode::Shell;
                self.attached = None;
                Task::batch([
                    operation::focus(Id::new(EDITOR)),
                    operation::move_cursor_to_end(Id::new(EDITOR)),
                ])
            }
            // Busy, or zsh still waits for the rest of a line.
            BlockAction::Rerun if tab.phase != Phase::Prompt || tab.waiting => {
                self.notice("la terminal está ocupada: repite cuando vuelva el prompt");
                Task::none()
            }
            BlockAction::Rerun => {
                let Submit::Shell(bytes) = editor::submit(Mode::Shell, &block.command) else {
                    return Task::none();
                };
                self.type_line(bytes)
            }
            BlockAction::Ask => {
                let label = match block.command.as_str() {
                    "" => "salida del shell".to_owned(),
                    command => command.to_owned(),
                };
                self.attached = Some((label, attach::context(block)));
                self.mode = Mode::Agent;
                operation::focus(Id::new(EDITOR))
            }
        }
    }

    /// Sends `command` to the agent session, starting one if needed.
    fn ask(&mut self, command: Command) {
        self.busy = true;
        self.show_agent = true;
        let _ = self.session().commands.send(command);
    }

    /// The running session, started on the current tab's host if there is none.
    fn session(&mut self) -> &Session {
        if self.session.is_none() {
            let target = self
                .tabs
                .get(self.current)
                .map_or(Target::Local, |t| t.target.clone());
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
                dirs: Dirs {
                    user_home: self.home.clone(),
                    state: self.home.join(".local/state/orinoco-term"),
                    adapters: installed_adapters(),
                },
                cwd: self.home.clone(),
                remote,
            };
            self.generation += 1;
            let generation = self.generation;
            let notify = self.notify.clone();
            let commands = agent::spawn(settings, move |note| {
                let _ = notify.unbounded_send((generation, note));
            });
            self.session = Some(Session {
                commands,
                target,
                profile: None,
            });
        }
        self.session.as_ref().expect("started above")
    }

    fn on_note(&mut self, note: Note) {
        match note {
            Note::Started(profile) => self.set_profile(profile),
            Note::Event(event) => {
                if let acp::driver::Event::Relay { to, .. } = &event {
                    self.set_profile(to.clone());
                }
                self.feed.apply(&event);
            }
            Note::Permission(ask, reply) => self.asking.push_back((ask, reply)),
            Note::Done(outcome) => {
                self.busy = false;
                if let Err(e) = outcome {
                    self.notice(e);
                    // Failed before it came up: the thread is gone, start afresh next time.
                    if self.session.as_ref().is_some_and(|s| s.profile.is_none()) {
                        self.session = None;
                    }
                }
            }
        }
    }

    fn set_profile(&mut self, profile: String) {
        if let Some(session) = &mut self.session {
            session.profile = Some(profile);
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let term: Element<'_, Message> = match self.tabs.get(self.current) {
            Some(tab) => iced_term::TerminalView::show(&tab.term).map(Message::Terminal),
            None => text("no tabs").into(),
        };
        let mut body = column![self.tab_bar()];
        let current = self.tabs.get(self.current);
        // At the prompt the editor is the input: the live terminal hides.
        let at_prompt = current.is_some_and(Tab::hides_terminal);
        let tab = current.filter(|t| !t.blocks.is_empty());
        if let Some(tab) = tab {
            // Rebuilt only when a block finishes, not on every terminal tick.
            let cards = lazy((tab.term.id, tab.finished), |_| {
                let first = tab.finished - tab.blocks.len() as u64;
                column(
                    tab.blocks
                        .iter()
                        .zip(first..)
                        .map(|(b, seq)| block_card(seq, b)),
                )
                .spacing(8)
                .padding([4, 2])
            });
            body = body.push(
                mouse_area(
                    container(scrollable(cards).anchor_bottom().height(Length::Fill))
                        .padding([6, 10])
                        .height(Length::FillPortion(3)),
                )
                .on_press(Message::Focus)
                .interaction(iced::mouse::Interaction::Idle),
            );
        }
        // The live terminal: the command running now, or a shell without
        // marks (ssh, bash) as a plain terminal.
        if !at_prompt {
            let share = if tab.is_none() { 3 } else { 2 };
            body = body.push(
                container(term)
                    .padding([6, 10])
                    .width(Length::Fill)
                    .height(Length::FillPortion(share)),
            );
        } else if tab.is_none() {
            body = body.push(space::vertical());
        }
        // A pending permission request shows even if the user hid the cards.
        if self.show_agent || !self.asking.is_empty() {
            body = body.push(self.agent());
        }
        // Always a stack, so opening the palette keeps the body's widget state.
        let mut layers = stack![body.push(self.editor())];
        if let Some(palette) = &self.palette {
            layers = layers.push(self.palette_view(palette));
        }
        guard(layers, Message::Run).into()
    }

    fn palette_view<'a>(&'a self, palette: &'a Palette) -> Element<'a, Message> {
        let input = text_input("busca una acción, o ssh <host>", &palette.query)
            .id(Id::new(PALETTE))
            .on_input(Message::Query)
            .on_submit(Message::RunFirst)
            .size(15)
            .padding([8, 4])
            .style(style::bare_input);
        let rows = column(palette.found.iter().take(8).enumerate().map(|(at, item)| {
            let color = if at == 0 { style::TEXT } else { style::MUTED };
            button(text(&item.label).size(13).color(color))
                .width(Length::Fill)
                .padding([6, 10])
                .style(style::ghost(color))
                .on_press(Message::Run(item.action.clone()))
                .into()
        }))
        .spacing(2);
        let card = container(
            column![
                input,
                rows,
                text("↩ ejecuta la primera   esc cierra")
                    .size(11)
                    .color(style::MUTED),
            ]
            .spacing(8),
        )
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

    fn tab_bar(&self) -> Element<'_, Message> {
        let mut bar = row![].spacing(6).align_y(iced::Alignment::Center);
        for (at, tab) in self.tabs.iter().enumerate() {
            let shortcut = if at < 9 {
                format!("  ⌘{}", at + 1)
            } else {
                String::new()
            };
            let label = row![
                text(tab.target.to_string()).size(13),
                text(shortcut).size(11).color(style::MUTED),
            ];
            bar = bar.push(
                button(label)
                    .padding([5, 12])
                    .style(style::tab(at == self.current))
                    .on_press(Message::Run(Action::Tab(at))),
            );
        }
        bar = bar
            .push(
                button(text("+").size(15))
                    .padding([2, 10])
                    .style(style::ghost(style::MUTED))
                    .on_press(Message::Run(Action::NewTab)),
            )
            .push(space::horizontal())
            .push(text("⌘P acciones · ssh").size(11).color(style::MUTED));
        container(bar.padding([6, 10]))
            .width(Length::Fill)
            .style(style::bar)
            .into()
    }

    fn agent(&self) -> Element<'_, Message> {
        let (who, color) = match &self.session {
            Some(s) => (
                format!(
                    "{} · {}",
                    s.profile.as_deref().unwrap_or("arrancando…"),
                    s.target
                ),
                style::AGENT,
            ),
            None => (
                "sin sesión · empieza en la pestaña actual".into(),
                style::MUTED,
            ),
        };
        let header = row![
            container(text(who).size(12))
                .padding([2, 8])
                .style(style::chip(color)),
            space::horizontal(),
            button(text("nueva sesión").size(12))
                .style(style::ghost(style::MUTED))
                .on_press(Message::Run(Action::NewSession)),
            button(text("ocultar ⌘J").size(12))
                .style(style::ghost(style::MUTED))
                .on_press(Message::Run(Action::ToggleAgent)),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        let cards = column(self.feed.entries.iter().map(card))
            .spacing(8)
            .padding([4, 2]);
        let mut area = column![
            header,
            scrollable(cards).anchor_bottom().height(Length::Fill)
        ]
        .spacing(8);
        if let Some((ask, _)) = self.asking.front() {
            let mut options = row![].spacing(6);
            for (id, label) in &ask.options {
                options = options.push(
                    button(text(label).size(12))
                        .padding([4, 12])
                        .on_press(Message::Answer(Some(id.clone()))),
                );
            }
            area = area.push(
                container(
                    column![text(format!("¿Permitir {}?", ask.title)).size(13), options].spacing(8),
                )
                .padding(12)
                .width(Length::Fill)
                .style(style::card(style::WARN)),
            );
        }
        container(area)
            .padding([8, 10])
            .width(Length::Fill)
            .height(Length::FillPortion(2))
            .style(style::bar)
            .into()
    }

    fn editor(&self) -> Element<'_, Message> {
        let (label, color, hint) = match self.mode {
            Mode::Shell => (
                "❯ terminal",
                style::ACCENT,
                "comando para la pestaña actual",
            ),
            Mode::Agent if self.busy => ("✦ agente", style::AGENT, "trabajando…"),
            Mode::Agent => ("✦ agente", style::AGENT, "pide algo, o /cambiar <perfil>"),
        };
        let chip = button(text(label).size(12).color(color))
            .padding([3, 10])
            .style(style::ghost(color))
            .on_press(Message::Run(Action::ToggleMode));
        let mut input = text_input(hint, &self.prompt)
            .id(Id::new(EDITOR))
            .on_input(Message::Prompt)
            .size(14)
            .padding([6, 4])
            .style(style::bare_input);
        if self.mode == Mode::Shell {
            input = input.font(style::MONO);
        }
        if !self.locked() {
            input = input.on_submit(Message::Send);
        }
        let place = self
            .tabs
            .get(self.current)
            .map_or(String::new(), |t| match &t.cwd {
                Some(cwd) => tilde(cwd, &self.home),
                None => t.target.to_string(),
            });
        let status = text(place).size(12).color(style::MUTED);
        let attached = self.attached.as_ref().map(|(label, _)| {
            button(text(format!("📎 {label}  ✕")).size(11).color(style::AGENT))
                .padding([2, 8])
                .style(style::ghost(style::AGENT))
                .on_press(Message::Detach)
        });
        let line = row![chip]
            .push(attached)
            .push(input)
            .push(status)
            .spacing(8)
            .align_y(iced::Alignment::Center);
        let keys = text(
            "⌘I terminal/agente   ⌘P acciones   ⌘T pestaña   ⌘1-9 ir   ⌘J tarjetas   ⌘W cerrar",
        )
        .size(11)
        .color(style::MUTED);
        column![
            container(line)
                .padding([4, 8])
                .width(Length::Fill)
                .style(style::card(color.scale_alpha(0.6))),
            keys,
        ]
        .spacing(4)
        .padding([8, 10])
        .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let terms = self
            .tabs
            .iter()
            .map(|t| t.term.subscription().map(Message::Terminal));
        // Escape only matters while the palette is open.
        let escape = self.palette.as_ref().map(|_| {
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                    ..
                }) => Some(Message::ClosePalette),
                _ => None,
            })
        });
        Subscription::batch(terms.chain(escape))
    }
}

fn card(entry: &Entry) -> Element<'_, Message> {
    match entry {
        Entry::User(t) => container(text(t).size(14))
            .padding([8, 12])
            .width(Length::Fill)
            .style(style::card(style::LINE))
            .into(),
        Entry::Agent(reply) => {
            container(markdown::view(reply.items(), style::reply()).map(Message::Link))
                .padding([4, 12])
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
                    text("⚙").size(13).color(style::MUTED),
                    text(title).size(13).font(style::MONO).width(Length::Fill),
                    container(text(status).size(11))
                        .padding([1, 6])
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
        Entry::Notice(t) => text(format!("· {t}")).size(12).color(style::MUTED).into(),
    }
}

/// A finished command: its line, how it ended and what it printed.
fn block_card(seq: u64, block: &Block) -> Element<'static, Message> {
    let (status, color) = match block.exit {
        Some(0) => ("0".to_owned(), style::OK),
        Some(code) => (code.to_string(), style::FAIL),
        None => ("·".to_owned(), style::MUTED),
    };
    // Output outside any command (.zshrc, job notices) has no line or code.
    let action = |label: &'static str, action| {
        button(text(label).size(11).color(style::MUTED))
            .padding([1, 6])
            .style(style::ghost(style::MUTED))
            .on_press(Message::Block(seq, action))
    };
    let mut actions = row![action("copiar", BlockAction::Copy)].spacing(2);
    // The editor holds one line: a multi-line command is only repeated.
    if !block.command.is_empty() && !block.command.contains('\n') {
        actions = actions.push(action("editar", BlockAction::Edit));
    }
    if !block.command.is_empty() {
        actions = actions.push(action("repetir", BlockAction::Rerun));
    }
    actions = actions.push(action("preguntar", BlockAction::Ask));
    let head: Element<'static, Message> = if block.command.is_empty() {
        row![
            text("salida del shell")
                .size(11)
                .color(style::MUTED)
                .width(Length::Fill),
            actions,
        ]
        .align_y(iced::Alignment::Center)
        .into()
    } else {
        row![
            text("❯").size(13).color(style::ACCENT),
            text(block.command.clone())
                .size(13)
                .font(style::MONO)
                .width(Length::Fill),
            actions,
            container(text(status).size(11))
                .padding([1, 6])
                .style(style::chip(color)),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .into()
    };
    let hidden = block.omitted;
    let mut output = column![];
    if hidden > 0 {
        output = output.push(
            text(format!("… {hidden} líneas antes"))
                .size(11)
                .color(style::MUTED),
        );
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
                    style::MONO_BOLD
                } else {
                    style::MONO
                })
        });
        output = output.push(
            rich_text::<(), _, _, _>(spans.collect::<Vec<_>>())
                .size(12)
                .font(style::MONO),
        );
    }
    let edge = if color == style::FAIL {
        style::FAIL.scale_alpha(0.5)
    } else {
        style::LINE
    };
    container(column![head, output].spacing(6))
        .padding([8, 12])
        .width(Length::Fill)
        .style(style::card(edge))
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

/// `path` with the home folder written as `~`.
fn tilde(path: &str, home: &std::path::Path) -> String {
    match std::path::Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.into(),
    }
}

/// A binary built next to this one.
fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}
