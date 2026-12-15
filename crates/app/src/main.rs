//! The orinoco-term window: tabs on top, the terminal, the agent's cards
//! below it and one editor at the bottom that types into the terminal or
//! talks to the agent (⌘I switches). `/cambiar <perfil>` moves the session.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use app::agent::{self, Ask, Command, Note, Reply, Settings};
use app::editor::{self, Mode, Submit};
use app::feed::{Entry, Feed};
use app::guard::guard;
use app::palette::{self, Action, Item};
use app::setup::{Target, host_session_vars, load_config, tab_command};
use app::shortcuts::{MASKED, Shortcut, shortcut};
use app::style;
use config::Config;
use harness::launch::{Dirs, Remote, installed_adapters};
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::keyboard::Modifiers;
use iced::widget::{
    Id, button, center, column, container, markdown, mouse_area, opaque, operation, row,
    scrollable, space, stack, text, text_input,
};
use iced::{Color, Element, Length, Size, Subscription, Task, window};
use iced_term::bindings::{Binding, BindingAction, InputKind};

const EDITOR: &str = "editor";
const PALETTE: &str = "palette";

fn main() -> iced::Result {
    for name in host_session_vars(std::env::vars().map(|(name, _)| name)) {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::remove_var(name) };
    }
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
}

struct App {
    home: PathBuf,
    shell: String,
    config: Config,
    tabs: Vec<Tab>,
    current: usize,
    /// The terminal area's size, as the view last reported it.
    term_size: Option<iced::Size>,
    next_id: u64,
    feed: Feed,
    prompt: String,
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
    markdown: markdown::Settings,
    palette: Option<Palette>,
}

/// The open command palette: what is typed and what it can run.
struct Palette {
    query: String,
    items: Vec<Item>,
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
    Select(usize),
    NewLocal,
    Prompt(String),
    Send,
    NewSession,
    Agent(u64, Note),
    Answer(Option<String>),
    Shortcut(Shortcut),
    ToggleMode,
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
        let (notify, notes) = unbounded();
        let show_agent = !feed.entries.is_empty();
        let mut app = Self {
            shell: std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()),
            home,
            config,
            tabs: Vec::new(),
            current: 0,
            term_size: None,
            next_id: 0,
            feed,
            prompt: String::new(),
            notify,
            session: None,
            generation: 0,
            asking: VecDeque::new(),
            busy: false,
            mode: Mode::default(),
            show_agent,
            markdown: style::reply(),
            palette: None,
        };
        app.open(Target::Local);
        let notes = Task::run(notes, |(generation, note)| Message::Agent(generation, note));
        (app, Task::batch([notes, operation::focus(Id::new(EDITOR))]))
    }

    fn open(&mut self, target: Target) {
        let (program, args) = tab_command(&target, &self.shell);
        let settings = iced_term::settings::Settings {
            backend: iced_term::settings::BackendSettings {
                program,
                args,
                working_directory: Some(self.home.clone()),
                ..Default::default()
            },
            font: iced_term::settings::FontSettings {
                size: 13.0,
                font_type: style::MONO,
                ..Default::default()
            },
            theme: iced_term::settings::ThemeSettings::new(Box::new(style::terminal_palette())),
        };
        match iced_term::Terminal::new(self.next_id, settings) {
            Ok(mut term) => {
                // The window's shortcuts must not also be typed into the shell.
                let swallow = MASKED
                    .iter()
                    .map(|key| {
                        let binding = Binding {
                            target: InputKind::Char((*key).into()),
                            modifiers: Modifiers::COMMAND,
                            terminal_mode_include: iced_term::TermMode::empty(),
                            terminal_mode_exclude: iced_term::TermMode::empty(),
                        };
                        (binding, BindingAction::Esc(String::new()))
                    })
                    .collect();
                term.handle(iced_term::Command::AddBindings(swallow));
                self.next_id += 1;
                self.tabs.push(Tab { target, term });
                self.select(self.tabs.len() - 1);
            }
            Err(e) => self.notice(format!("terminal: {e}")),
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
        match message {
            Message::Terminal(iced_term::Event::BackendCall(id, cmd)) => {
                let Some(at) = self.tabs.iter().position(|t| t.term.id == id) else {
                    return Task::none();
                };
                if let iced_term::BackendCommand::Resize(Some(size), _) = &cmd {
                    self.term_size = Some(*size);
                }
                let action = self.tabs[at]
                    .term
                    .handle(iced_term::Command::ProxyToBackend(cmd));
                if let iced_term::actions::Action::Shutdown = action {
                    self.tabs.remove(at);
                    if self.tabs.is_empty() {
                        return window::latest().and_then(window::close);
                    }
                    self.select(self.current.min(self.tabs.len() - 1));
                }
            }
            Message::Select(at) => self.select(at),
            Message::NewLocal => self.open(Target::Local),
            Message::Prompt(prompt) => self.prompt = prompt,
            Message::Send => self.send(),
            Message::NewSession => self.new_session(),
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
            Message::ToggleMode => return self.toggle_mode(),
            Message::Link(uri) => {
                // Only web links: a reply must not open local files or apps.
                if uri.starts_with("https://") || uri.starts_with("http://") {
                    let _ = std::process::Command::new("open").arg(uri).spawn();
                }
            }
            Message::Shortcut(key) => return self.on_shortcut(key),
            Message::Query(query) => {
                if let Some(palette) = &mut self.palette {
                    palette.query = query;
                }
            }
            Message::RunFirst => {
                let first = self
                    .palette
                    .as_ref()
                    .and_then(|p| palette::search(&p.items, &p.query).into_iter().next());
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
        self.palette = Some(Palette {
            query: String::new(),
            items: palette::items(&hosts, &profiles),
        });
        operation::focus(Id::new(PALETTE))
    }

    fn close_palette(&mut self) -> Task<Message> {
        self.palette = None;
        operation::focus(Id::new(EDITOR))
    }

    fn run(&mut self, action: Action) -> Task<Message> {
        let focus = self.close_palette();
        match action {
            Action::NewTab => self.open(Target::Local),
            Action::Ssh(host) => self.open(Target::Ssh(host)),
            Action::Profile(profile) => {
                if self.busy {
                    self.notice("el agente está ocupado: cambia cuando termine");
                } else {
                    self.feed.user(&format!("/cambiar {profile}"));
                    self.ask(Command::Switch(profile));
                }
            }
            Action::NewSession => self.new_session(),
            Action::ToggleAgent => self.show_agent = !self.show_agent,
            Action::ToggleMode => return self.toggle_mode(),
        }
        focus
    }

    fn toggle_mode(&mut self) -> Task<Message> {
        self.mode = self.mode.toggled();
        self.close_palette()
    }

    /// A notice the user must see, so the agent area opens to show it.
    fn notice(&mut self, text: impl Into<String>) {
        self.feed.notice(text);
        self.show_agent = true;
    }

    fn on_shortcut(&mut self, key: Shortcut) -> Task<Message> {
        match key {
            Shortcut::ToggleMode => return self.toggle_mode(),
            Shortcut::NewTab => self.open(Target::Local),
            Shortcut::CloseTab => {
                if !self.tabs.is_empty() {
                    self.tabs.remove(self.current);
                }
                if self.tabs.is_empty() {
                    return window::latest().and_then(window::close);
                }
                self.select(self.current.min(self.tabs.len() - 1));
            }
            Shortcut::ToggleAgent => self.show_agent = !self.show_agent,
            Shortcut::Tab(at) if at < self.tabs.len() => self.select(at),
            Shortcut::Palette if self.palette.is_some() => return self.close_palette(),
            Shortcut::Palette => return self.open_palette(),
            Shortcut::Escape if self.palette.is_some() => return self.close_palette(),
            Shortcut::Tab(_) | Shortcut::Escape => {}
        }
        Task::none()
    }

    fn send(&mut self) {
        if self.mode == Mode::Agent && self.busy {
            return;
        }
        let line = std::mem::take(&mut self.prompt);
        let command = match editor::submit(self.mode, &line) {
            Submit::Shell(bytes) => {
                if let Some(tab) = self.tabs.get_mut(self.current) {
                    tab.term.handle(iced_term::Command::ProxyToBackend(
                        iced_term::BackendCommand::Write(bytes),
                    ));
                }
                return;
            }
            Submit::Nothing => return,
            Submit::Prompt(text) => {
                self.feed.user(&text);
                Command::Prompt(text)
            }
            Submit::Switch(profile) => {
                self.feed.user(&format!("/cambiar {profile}"));
                Command::Switch(profile)
            }
        };
        self.ask(command);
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
            Note::Permission(ask, reply) => {
                self.asking.push_back((ask, reply));
                self.show_agent = true;
            }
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
        let mut body = column![
            self.tab_bar(),
            container(term)
                .padding([6, 10])
                .width(Length::Fill)
                .height(Length::FillPortion(3)),
        ];
        if self.show_agent {
            body = body.push(self.agent());
        }
        // Always a stack, so opening the palette keeps the body's widget state.
        let mut layers = stack![body.push(self.editor())];
        if let Some(palette) = &self.palette {
            layers = layers.push(self.palette_view(palette));
        }
        layers.into()
    }

    fn palette_view<'a>(&'a self, palette: &'a Palette) -> Element<'a, Message> {
        let input = text_input("busca una acción, o ssh <host>", &palette.query)
            .id(Id::new(PALETTE))
            .on_input(Message::Query)
            .on_submit(Message::RunFirst)
            .size(15)
            .padding([8, 4])
            .style(style::bare_input);
        let found = palette::search(&palette.items, &palette.query);
        let rows = column(found.into_iter().take(8).enumerate().map(|(at, item)| {
            let color = if at == 0 { style::TEXT } else { style::MUTED };
            button(text(item.label).size(13).color(color))
                .width(Length::Fill)
                .padding([6, 10])
                .style(style::ghost(color))
                .on_press(Message::Run(item.action))
                .into()
        }))
        .spacing(2);
        let card = container(
            column![
                guard(input),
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
                .style(|_| container::Style {
                    background: Some(
                        Color {
                            a: 0.45,
                            ..Color::BLACK
                        }
                        .into(),
                    ),
                    ..container::Style::default()
                }),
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
                    .on_press(Message::Select(at)),
            );
        }
        bar = bar
            .push(
                button(text("+").size(15))
                    .padding([2, 10])
                    .style(style::ghost(style::MUTED))
                    .on_press(Message::NewLocal),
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
                .on_press(Message::NewSession),
            button(text("ocultar ⌘J").size(12))
                .style(style::ghost(style::MUTED))
                .on_press(Message::Shortcut(Shortcut::ToggleAgent)),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center);
        let cards = column(self.feed.entries.iter().map(|e| card(e, self.markdown)))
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
            .on_press(Message::ToggleMode);
        let mut input = text_input(hint, &self.prompt)
            .id(Id::new(EDITOR))
            .on_input(Message::Prompt)
            .size(14)
            .padding([6, 4])
            .style(style::bare_input);
        if self.mode == Mode::Shell {
            input = input.font(style::MONO);
        }
        if !(self.mode == Mode::Agent && self.busy) {
            input = input.on_submit(Message::Send);
        }
        let place = self
            .tabs
            .get(self.current)
            .map_or(String::new(), |t| t.target.to_string());
        let status = text(place).size(12).color(style::MUTED);
        let line = row![chip, guard(input), status]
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
                .style(style::card(Color { a: 0.6, ..color })),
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
        let keys = iced::event::listen_with(|event, _, _| match event {
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                shortcut(&key, modifiers).map(Message::Shortcut)
            }
            _ => None,
        });
        Subscription::batch(terms.chain([keys]))
    }
}

fn card(entry: &Entry, md: markdown::Settings) -> Element<'_, Message> {
    match entry {
        Entry::User(t) => container(text(t).size(14))
            .padding([8, 12])
            .width(Length::Fill)
            .style(style::card(style::LINE))
            .into(),
        Entry::Agent(reply) => container(markdown::view(reply.items(), md).map(Message::Link))
            .padding([4, 12])
            .width(Length::Fill)
            .into(),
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

/// A binary built next to this one.
fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}
