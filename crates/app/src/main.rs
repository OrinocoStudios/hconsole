//! The orinoco-term window: terminal tabs (local or SSH) on the left, the
//! agent panel on the right. Type `/cambiar <perfil>` in the panel to move
//! the session to another profile.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use app::agent::{self, Ask, Command, Note, Reply, Settings};
use app::feed::{Entry, Feed};
use app::setup::{Target, host_session_vars, load_config, tab_command};
use config::Config;
use harness::launch::{Dirs, Remote, installed_adapters};
use iced::futures::channel::mpsc::{UnboundedSender, unbounded};
use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Element, Length, Size, Subscription, Task, window};

const PANEL_WIDTH: f32 = 420.0;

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
    host: String,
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
    Host(String),
    NewSsh,
    Prompt(String),
    Send,
    NewSession,
    Agent(u64, Note),
    Answer(Option<String>),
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
        let mut app = Self {
            shell: std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()),
            home,
            config,
            tabs: Vec::new(),
            current: 0,
            term_size: None,
            next_id: 0,
            host: String::new(),
            feed,
            prompt: String::new(),
            notify,
            session: None,
            generation: 0,
            asking: VecDeque::new(),
            busy: false,
        };
        app.open(Target::Local);
        let notes = Task::run(notes, |(generation, note)| Message::Agent(generation, note));
        (app, notes)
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
            ..Default::default()
        };
        match iced_term::Terminal::new(self.next_id, settings) {
            Ok(term) => {
                self.next_id += 1;
                self.tabs.push(Tab { target, term });
                self.select(self.tabs.len() - 1);
            }
            Err(e) => self.feed.notice(format!("terminal: {e}")),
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
            Message::Host(host) => self.host = host,
            Message::NewSsh => {
                let host = self.host.trim().to_owned();
                if !host.is_empty() {
                    self.open(Target::Ssh(host));
                    self.host.clear();
                }
            }
            Message::Prompt(prompt) => self.prompt = prompt,
            Message::Send => self.send(),
            Message::NewSession => {
                self.session = None;
                self.asking.clear();
                self.busy = false;
                self.feed.notice("new session");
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
        }
        Task::none()
    }

    fn send(&mut self) {
        let text = self.prompt.trim().to_owned();
        if text.is_empty() || self.busy {
            return;
        }
        self.prompt.clear();
        self.feed.user(&text);
        self.busy = true;
        let command = match text
            .strip_prefix("/cambiar ")
            .or_else(|| text.strip_prefix("/switch "))
        {
            Some(to) => Command::Switch(to.trim().into()),
            None => Command::Prompt(text),
        };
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
                    self.feed.notice(e);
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
        row![self.terminals(), self.panel()].into()
    }

    fn terminals(&self) -> Element<'_, Message> {
        let mut bar = row![].spacing(4);
        for (at, tab) in self.tabs.iter().enumerate() {
            let label = format!("{} {}", tab.target, tab.term.id);
            let style = if at == self.current {
                button::primary
            } else {
                button::secondary
            };
            bar = bar.push(
                button(text(label).size(13))
                    .style(style)
                    .on_press(Message::Select(at)),
            );
        }
        bar = bar
            .push(button(text("+").size(13)).on_press(Message::NewLocal))
            .push(
                text_input("ssh host", &self.host)
                    .on_input(Message::Host)
                    .on_submit(Message::NewSsh)
                    .size(13)
                    .width(160),
            );
        let term: Element<'_, Message> = match self.tabs.get(self.current) {
            Some(tab) => iced_term::TerminalView::show(&tab.term).map(Message::Terminal),
            None => text("no tabs").into(),
        };
        column![
            bar.padding(4),
            container(term).width(Length::Fill).height(Length::Fill)
        ]
        .width(Length::Fill)
        .into()
    }

    fn panel(&self) -> Element<'_, Message> {
        let header = match &self.session {
            Some(s) => format!("{} · {}", s.profile.as_deref().unwrap_or("…"), s.target),
            None => "no session · starts on the current tab".into(),
        };
        let feed = column(self.feed.entries.iter().map(entry))
            .spacing(8)
            .padding(4);
        let mut panel = column![
            row![
                text(header).size(13).width(Length::Fill),
                button(text("new").size(12)).on_press(Message::NewSession)
            ]
            .spacing(6),
            scrollable(feed).anchor_bottom().height(Length::Fill),
        ]
        .spacing(8)
        .padding(8);
        if let Some((ask, _)) = self.asking.front() {
            let mut options = row![].spacing(4);
            for (id, label) in &ask.options {
                options = options
                    .push(button(text(label).size(12)).on_press(Message::Answer(Some(id.clone()))));
            }
            panel = panel
                .push(column![text(format!("Allow {}?", ask.title)).size(13), options].spacing(4));
        }
        let hint = if self.busy {
            "working…"
        } else {
            "ask, or /cambiar <perfil>"
        };
        let input = text_input(hint, &self.prompt)
            .on_input(Message::Prompt)
            .size(14);
        panel = panel.push(if self.busy {
            input
        } else {
            input.on_submit(Message::Send)
        });
        container(panel)
            .width(PANEL_WIDTH)
            .height(Length::Fill)
            .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let terms = self
            .tabs
            .iter()
            .map(|t| t.term.subscription().map(Message::Terminal));
        Subscription::batch(terms)
    }
}

fn entry(entry: &Entry) -> Element<'_, Message> {
    match entry {
        Entry::User(t) => text(format!("› {t}")).size(14).into(),
        Entry::Agent(t) => text(t).size(14).into(),
        Entry::Tool { title, status, .. } => text(format!("⚙ {title} [{status}]")).size(12).into(),
        Entry::Notice(t) => text(format!("· {t}")).size(12).into(),
    }
}

/// A binary built next to this one.
fn beside_exe(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}
