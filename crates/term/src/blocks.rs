//! Command blocks (not in upstream iced_term). The shell hooks print OSC 133
//! marks: `A` before each prompt, `C;<command>` when a command starts and
//! `D;<exit>` when it ends. A [`Recorder`] runs each command's output through
//! its own small terminal and keeps the result as a [`Block`]. An
//! [`Observer`] does that on the PTY's reader, before alacritty sees the
//! bytes, and clears the live terminal at each prompt so it only shows the
//! current one.

use config::say;
use std::io::{self, Read};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
/// The colour types a [`Run`] carries, for callers that map them.
pub use alacritty_terminal::vte::ansi::{Color as Ansi, NamedColor, Rgb};
use alacritty_terminal::vte::ansi::{Color, Processor};

/// The most lines a block keeps; a longer output keeps its end.
pub const MAX_LINES: usize = 200;

/// A shell mark, as the hooks print it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    /// `A`: a prompt starts.
    Prompt,
    /// `C;<command>`: the command line starts running.
    Command(String),
    /// `D;<exit>`: the command ended, with its exit code if the shell gave one.
    Done(Option<i32>),
    /// OSC 7 `file://<host><path>`: the shell's working directory.
    Cwd(String),
}

/// Where the shell is, as its marks tell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Phase {
    /// No marks yet: a shell without hooks (ssh, bash) or still starting.
    #[default]
    Unknown,
    /// At its prompt, waiting for a command.
    Prompt,
    /// Running a command.
    Running,
}

/// What the PTY thread hands the app.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Shared {
    /// Commands finished since the app last took them.
    pub blocks: Vec<Block>,
    pub phase: Phase,
    /// A new directory, since the app last took the state.
    pub cwd: Option<String>,
    /// A prompt or command mark arrived since the app last took the state:
    /// the shell answered what was sent to it.
    pub marked: bool,
}

impl Shared {
    /// What changed since the last call; the phase stays.
    pub fn take(&mut self) -> Shared {
        Shared {
            blocks: std::mem::take(&mut self.blocks),
            phase: self.phase,
            cwd: self.cwd.take(),
            marked: std::mem::take(&mut self.marked),
        }
    }
}

/// The variable that hands the shell its terminal's mark token.
pub const MARK_ENV: &str = "ORINOCO_MARK";

/// A fresh, unguessable mark token.
pub fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let hasher = std::collections::hash_map::RandomState::new().build_hasher();
    format!("{:016x}", hasher.finish())
}

/// The OSC bodies we read: shell marks and the working directory.
const PREFIXES: [&[u8]; 2] = [b"133;", b"7;file://"];
/// Longer OSC bodies are not ours (a command line is far shorter).
const MAX_OSC: usize = 4096;

/// Finds marks in the PTY's output, even when one is split across reads.
#[derive(Debug, Default)]
pub struct Scanner {
    state: State,
    /// Shell marks must carry it (`133;A;<token>`), so a program or a
    /// nested shell printing its own marks cannot drive the app. Empty: no
    /// token field.
    token: Vec<u8>,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Ground,
    Esc,
    /// Inside `ESC ]`, with the body so far.
    Osc(Vec<u8>),
    /// Inside an OSC, after an ESC that may start its `ESC \\` terminator.
    OscEsc(Vec<u8>),
}

impl Scanner {
    pub fn with_token(token: Vec<u8>) -> Self {
        Self {
            token,
            ..Self::default()
        }
    }

    /// The marks that end in `chunk`, each with the offset just past it.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<(usize, Mark)> {
        let mut marks = Vec::new();
        for (at, &byte) in chunk.iter().enumerate() {
            self.state = match (std::mem::take(&mut self.state), byte) {
                // `ESC ]` also starts a new OSC inside an unterminated one.
                (State::Esc | State::OscEsc(_), b']') => State::Osc(Vec::new()),
                (State::Osc(body), 0x07) | (State::OscEsc(body), b'\\') => {
                    marks.extend(parse(&body, &self.token).map(|mark| (at + 1, mark)));
                    State::Ground
                }
                (State::Osc(body), 0x1b) => State::OscEsc(body),
                (State::Osc(mut body), byte) => {
                    body.push(byte);
                    // Drop out early from OSCs that are not ours.
                    let ours = PREFIXES
                        .iter()
                        .any(|p| body.starts_with(p) || p.starts_with(&body));
                    if ours && body.len() <= MAX_OSC {
                        State::Osc(body)
                    } else {
                        State::Ground
                    }
                }
                (_, 0x1b) => State::Esc,
                _ => State::Ground,
            };
        }
        marks
    }
}

/// Text the zsh hooks percent-encoded.
fn decoded(bytes: &[u8]) -> String {
    percent_encoding::percent_decode(bytes)
        .decode_utf8_lossy()
        .into_owned()
}

/// The mark an OSC body stands for, if it is one of ours.
fn parse(body: &[u8], token: &[u8]) -> Option<Mark> {
    if let Some(url) = body.strip_prefix(PREFIXES[1]) {
        // `file://<host><path>`: the path starts at the first slash.
        let path = &url[url.iter().position(|&b| b == b'/')?..];
        return Some(Mark::Cwd(decoded(path)));
    }
    let (&kind, mut rest) = body.strip_prefix(PREFIXES[0])?.split_first()?;
    if !token.is_empty() {
        rest = rest.strip_prefix(b";")?.strip_prefix(token)?;
    }
    let (kind, payload) = match (kind, rest) {
        (kind, []) => (kind, None),
        (kind, [b';', payload @ ..]) => (kind, Some(payload)),
        _ => return None,
    };
    match kind {
        b'A' => Some(Mark::Prompt),
        // The hook percent-encodes the line, so it may span several.
        b'C' => Some(Mark::Command(decoded(payload.unwrap_or_default()))),
        b'D' => Some(Mark::Done(
            payload
                .map(String::from_utf8_lossy)
                .and_then(|code| code.trim().parse().ok()),
        )),
        _ => None,
    }
}

/// A run of text that shares one style.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Run {
    pub text: String,
    pub fg: Color,
    pub bold: bool,
}

/// One finished command and what it printed.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Block {
    pub command: String,
    pub exit: Option<i32>,
    pub lines: Vec<Vec<Run>>,
    /// Lines dropped from the start of a long output.
    pub omitted: usize,
    /// The directory the command started in, as our prompt mark confirmed it.
    pub cwd: Option<String>,
    /// From the command's start to its end; none for output outside commands.
    pub took: Option<Duration>,
    /// The git branch the command ran on: the app knows it, not the shell.
    pub branch: Option<String>,
    /// The command erased the scrollback (`clear`, `reset`): the blocks
    /// before it go, as the screen did.
    pub cleared: bool,
}

impl Block {
    /// The output as plain text, one line per row.
    pub fn output(&self) -> String {
        let mut text = String::new();
        for (at, line) in self.lines.iter().enumerate() {
            if at > 0 {
                text.push('\n');
            }
            line.iter().for_each(|run| text.push_str(&run.text));
        }
        text
    }

    /// Says how many lines were dropped above the kept ones, if any.
    pub fn omitted_note(&self) -> Option<String> {
        (self.omitted > 0).then(|| say!("… {} earlier lines", "… {} líneas antes", self.omitted))
    }

    /// The output as text, under a note of the lines dropped above it.
    pub fn text(&self) -> String {
        match self.omitted_note() {
            Some(note) => format!("{note}\n{}", self.output()),
            None => self.output(),
        }
    }
}

/// What one chunk of output produced.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    pub finished: Vec<Block>,
    /// The phase the chunk left the shell in, if it changed.
    pub phase: Option<Phase>,
    /// The directory our prompt mark confirmed.
    pub cwd: Option<String>,
}

/// Turns the PTY's output into blocks.
pub struct Recorder {
    scanner: Scanner,
    /// The output being recorded: a command's, or output outside any
    /// command (from start, or a command's end, to the next prompt: .zshrc
    /// errors, job notices), which the hidden prompt would otherwise lose.
    open: Option<Running>,
    /// The last directory reported; only our own prompt mark confirms it,
    /// so a nested or remote shell's OSC 7 is dropped.
    cwd: Option<String>,
    /// The directory the last prompt confirmed: where the next command runs.
    here: Option<String>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self::with_token(Vec::new())
    }
}

impl Recorder {
    pub fn with_token(token: Vec<u8>) -> Self {
        Self {
            scanner: Scanner::with_token(token),
            open: Some(Running::new(None, None, Instant::now())),
            cwd: None,
            here: None,
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Recorded {
        self.feed_at(chunk, Instant::now())
    }

    /// [`Self::feed`] with the chunk arriving at `now`.
    pub fn feed_at(&mut self, chunk: &[u8], now: Instant) -> Recorded {
        let mut recorded = Recorded::default();
        let mut start = 0;
        for (end, mark) in self.scanner.feed(chunk) {
            if let Some(open) = &mut self.open {
                open.feed(&chunk[start..end]);
            }
            start = end;
            match mark {
                Mark::Cwd(path) => self.cwd = Some(path),
                Mark::Prompt => {
                    recorded.phase = Some(Phase::Prompt);
                    recorded.cwd = self.cwd.take();
                    if recorded.cwd.is_some() {
                        self.here = recorded.cwd.clone();
                    }
                    if self.open.as_ref().is_some_and(Running::is_idle) {
                        let idle = self.open.take().map(|idle| idle.finish(None, now));
                        recorded
                            .finished
                            .extend(idle.filter(|block| !block.lines.is_empty()));
                    }
                }
                Mark::Command(command) => {
                    // A command that never ended (ssh, a nested shell) ends here.
                    let started = Running::new(Some(command), self.here.clone(), now);
                    let open = self.open.replace(started);
                    recorded.finished.extend(
                        open.filter(|open| !open.is_idle())
                            .map(|open| open.finish(None, now)),
                    );
                    self.cwd = None;
                    recorded.phase = Some(Phase::Running);
                }
                Mark::Done(exit) => {
                    if self.open.as_ref().is_some_and(|open| !open.is_idle()) {
                        let idle = Running::new(None, None, now);
                        let open = self.open.replace(idle);
                        recorded
                            .finished
                            .extend(open.map(|open| open.finish(exit, now)));
                    }
                }
            }
        }
        if let Some(open) = &mut self.open {
            open.feed(&chunk[start..]);
        }
        recorded
    }
}

/// Columns of the terminal a block is recorded in. Wrapped lines are joined
/// back, so this only bounds memory, not line length.
const COLUMNS: usize = 200;
const SCREEN_LINES: usize = 24;

/// Output being recorded, in its own terminal.
struct Running {
    /// The command line; `None` for output outside any command.
    command: Option<String>,
    cwd: Option<String>,
    started: Instant,
    term: Term<VoidListener>,
    parser: Processor,
    newlines: usize,
    /// Saw "erase saved lines" (CSI 3J).
    cleared: bool,
    /// The last bytes of the previous read: the sequence may span two.
    tail: Vec<u8>,
}

/// CSI 3J: erase the saved lines. `clear` sends it; full-screen programs
/// only erase the screen (CSI 2J).
const ERASE_SCROLLBACK: &[u8] = b"\x1b[3J";

impl Running {
    fn new(command: Option<String>, cwd: Option<String>, started: Instant) -> Self {
        let config = Config {
            scrolling_history: MAX_LINES,
            ..Config::default()
        };
        let size = TermSize::new(COLUMNS, SCREEN_LINES);
        Self {
            command,
            cwd,
            started,
            term: Term::new(config, &size, VoidListener),
            parser: Processor::new(),
            newlines: 0,
            cleared: false,
            tail: Vec::new(),
        }
    }

    fn is_idle(&self) -> bool {
        self.command.is_none()
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.newlines += bytes.iter().filter(|&&b| b == b'\n').count();
        if !self.cleared {
            self.tail.extend_from_slice(bytes);
            self.cleared = self
                .tail
                .windows(ERASE_SCROLLBACK.len())
                .any(|w| w == ERASE_SCROLLBACK);
            let keep = self.tail.len().saturating_sub(ERASE_SCROLLBACK.len() - 1);
            self.tail.drain(..keep);
        }
        self.parser.advance(&mut self.term, bytes);
    }

    fn finish(self, exit: Option<i32>, now: Instant) -> Block {
        let mut lines = lines(&self.term);
        // Once history is full, lines fell off its top: count them by newline.
        let history_full = self.term.grid().history_size() >= MAX_LINES;
        let seen = if history_full {
            lines.len().max(self.newlines)
        } else {
            lines.len()
        };
        lines.drain(..lines.len().saturating_sub(MAX_LINES));
        let took = self
            .command
            .is_some()
            .then(|| now.saturating_duration_since(self.started));
        Block {
            command: self.command.unwrap_or_default(),
            exit,
            omitted: seen - lines.len(),
            lines,
            cwd: self.cwd,
            branch: None,
            // Our own prompt clears the screen too: only a command counts.
            cleared: self.cleared && took.is_some(),
            took,
        }
    }
}

/// The terminal's text, top to bottom, with wrapped rows joined and trailing
/// blanks dropped.
fn lines(term: &Term<VoidListener>) -> Vec<Vec<Run>> {
    let grid = term.grid();
    let mut lines = Vec::new();
    let mut line: Vec<Run> = Vec::new();
    for row in grid.topmost_line().0..=grid.bottommost_line().0 {
        let row = &grid[Line(row)];
        for column in 0..grid.columns() {
            let cell = &row[Column(column)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            match line.last_mut() {
                Some(run) if run.fg == cell.fg && run.bold == bold => run.text.push(cell.c),
                _ => line.push(Run {
                    text: cell.c.to_string(),
                    fg: cell.fg,
                    bold,
                }),
            }
        }
        if !row[Column(grid.columns() - 1)]
            .flags
            .contains(Flags::WRAPLINE)
        {
            lines.push(trim_end(std::mem::take(&mut line)));
        }
    }
    while lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    lines
}

/// `line` without its trailing blanks.
fn trim_end(mut line: Vec<Run>) -> Vec<Run> {
    while let Some(run) = line.last_mut() {
        let kept = run.text.trim_end().len();
        if kept > 0 {
            run.text.truncate(kept);
            break;
        }
        line.pop();
    }
    line
}

/// Wraps the PTY's reader: passes the output through unchanged and, for a
/// shell with our hooks, records it into `shared`.
pub struct Observer<R> {
    inner: R,
    /// `None` for a shell without hooks (ssh, bash): nothing to record.
    recorder: Option<Recorder>,
    shared: Arc<Mutex<Shared>>,
}

impl<R> Observer<R> {
    pub fn new(inner: R, shared: Arc<Mutex<Shared>>, token: Option<Vec<u8>>) -> Self {
        Self {
            inner,
            recorder: token.map(Recorder::with_token),
            shared,
        }
    }
}

impl<R: Read> Read for Observer<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        let Some(recorder) = &mut self.recorder else {
            return Ok(read);
        };
        let recorded = recorder.feed(&buf[..read]);
        let changed =
            !recorded.finished.is_empty() || recorded.phase.is_some() || recorded.cwd.is_some();
        if changed {
            let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            shared.blocks.extend(recorded.finished);
            if let Some(phase) = recorded.phase {
                shared.phase = phase;
                shared.marked = true;
            }
            if recorded.cwd.is_some() {
                shared.cwd = recorded.cwd;
            }
        }
        Ok(read)
    }
}

/// alacritty's PTY with an [`Observer`] on its reader. Writes, polling and
/// resizes go to the PTY itself.
#[cfg(unix)]
pub(crate) struct MarkedPty {
    pty: alacritty_terminal::tty::Pty,
    reader: Observer<std::fs::File>,
}

#[cfg(unix)]
mod marked {
    use std::fs::File;
    use std::io;
    use std::sync::{Arc, Mutex};

    use alacritty_terminal::event::{OnResize, WindowSize};
    use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, Pty};
    use polling::{Event, PollMode, Poller};

    use super::{MarkedPty, Observer, Shared};

    impl MarkedPty {
        pub(crate) fn new(
            pty: Pty,
            blocks: Arc<Mutex<Shared>>,
            token: Option<Vec<u8>>,
        ) -> io::Result<Self> {
            // A second handle on the same PTY: reads go through the observer.
            let reader = Observer::new(pty.file().try_clone()?, blocks, token);
            Ok(Self { pty, reader })
        }
    }

    impl EventedReadWrite for MarkedPty {
        type Reader = Observer<File>;
        type Writer = File;

        unsafe fn register(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            unsafe { self.pty.register(poll, interest, mode) }
        }

        fn reregister(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            self.pty.reregister(poll, interest, mode)
        }

        fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
            self.pty.deregister(poll)
        }

        fn reader(&mut self) -> &mut Observer<File> {
            &mut self.reader
        }

        fn writer(&mut self) -> &mut File {
            self.pty.writer()
        }
    }

    impl EventedPty for MarkedPty {
        fn next_child_event(&mut self) -> Option<ChildEvent> {
            self.pty.next_child_event()
        }
    }

    impl OnResize for MarkedPty {
        fn on_resize(&mut self, size: WindowSize) {
            self.pty.on_resize(size);
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::vte::ansi::NamedColor;

    use super::*;

    const A: &[u8] = b"\x1b]133;A\x07";

    fn text(block: &Block) -> Vec<String> {
        if block.lines.is_empty() {
            return Vec::new();
        }
        block.output().split('\n').map(Into::into).collect()
    }

    #[test]
    fn scanner_reads_each_mark_and_where_it_ends() {
        let chunk = b"x\x1b]133;A\x07$ \x1b]133;C;ls -la\x07out\x1b]133;D;2\x1b\\";
        let marks = Scanner::default().feed(chunk);
        assert_eq!(
            marks,
            vec![
                (9, Mark::Prompt),
                (26, Mark::Command("ls -la".into())),
                (chunk.len(), Mark::Done(Some(2))),
            ]
        );
    }

    #[test]
    fn scanner_joins_a_mark_split_across_reads() {
        let mut scanner = Scanner::default();
        assert_eq!(scanner.feed(b"out\x1b]13"), vec![]);
        assert_eq!(scanner.feed(b"3;D;0\x07$ "), vec![(6, Mark::Done(Some(0)))]);
    }

    #[test]
    fn scanner_ignores_other_sequences_and_plain_text() {
        let mut scanner = Scanner::default();
        let chunk = b"\x1b]0;title\x07]133;A\x07\x1b[31m133;C\x07";
        assert_eq!(scanner.feed(chunk), vec![]);
    }

    #[test]
    fn scanner_reads_a_mark_right_after_an_unterminated_osc() {
        let marks = Scanner::default().feed(b"\x1b]0;title\x1b]133;A\x07");
        assert_eq!(marks, vec![(17, Mark::Prompt)]);
    }

    #[test]
    fn scanner_reads_the_working_directory() {
        let marks = Scanner::default().feed(b"\x1b]7;file://mac/Users/me/My%20Dir\x07");
        assert_eq!(marks, vec![(33, Mark::Cwd("/Users/me/My Dir".into()))]);
    }

    #[test]
    fn scanner_reads_marks_without_payload() {
        let marks = Scanner::default().feed(b"\x1b]133;C\x07\x1b]133;D\x07");
        assert_eq!(
            marks,
            vec![(8, Mark::Command(String::new())), (16, Mark::Done(None))]
        );
    }

    #[test]
    fn a_block_remembers_where_it_started() {
        let mut recorder = Recorder::default();
        recorder.feed(b"\x1b]7;file://mac/proj\x07\x1b]133;A\x07$ ");
        // `cd sub` moves the shell, but the command ran from /proj.
        let cd =
            b"\x1b]133;C;cd sub\x07\x1b]133;D;0\x07\x1b]7;file://mac/proj/sub\x07\x1b]133;A\x07";
        let done = recorder.feed(cd);
        assert_eq!(done.finished[0].cwd.as_deref(), Some("/proj"));
        // The next one starts in /proj/sub.
        let ls = recorder.feed(b"\x1b]133;C;ls\x07\x1b]133;D;0\x07\x1b]133;A\x07");
        assert_eq!(ls.finished[0].cwd.as_deref(), Some("/proj/sub"));
    }

    #[test]
    fn a_command_that_wipes_the_scrollback_asks_for_a_clear() {
        let mut recorder = Recorder::default();
        // `clear` with xterm's terminfo: home, erase screen, erase saved lines.
        let clear = recorder.feed(b"\x1b]133;C;clear\x07\x1b[H\x1b[2J\x1b[3J\x1b]133;D;0\x07");
        assert!(clear.finished[0].cleared);
        // The sequence split across reads still counts.
        recorder.feed(b"\x1b]133;C;reset\x07\x1b[");
        let split = recorder.feed(b"3J\x1b]133;D;0\x07");
        assert!(split.finished[0].cleared);
        // Erasing only the screen (a full-screen program) keeps the blocks.
        let screen = recorder.feed(b"\x1b]133;C;top\x07\x1b[2J\x1b]133;D;0\x07");
        assert!(!screen.finished[0].cleared);
    }

    #[test]
    fn a_block_knows_how_long_it_took() {
        let mut recorder = Recorder::default();
        let start = Instant::now();
        recorder.feed_at(b"\x1b]133;C;sleep 1\x07", start);
        let done = recorder.feed_at(
            b"\x1b]133;D;0\x07\x1b]133;A\x07",
            start + Duration::from_millis(1500),
        );
        assert_eq!(done.finished[0].took, Some(Duration::from_millis(1500)));
        // Output outside a command (a job notice) has no duration.
        recorder.feed(b"\x1b]133;C;true\x07\x1b]133;D;0\x07[1] done\r\n");
        let idle = recorder.feed(A);
        assert_eq!(idle.finished[0].command, "");
        assert_eq!(idle.finished[0].took, None);
    }

    #[test]
    fn a_command_between_its_marks_becomes_a_block() {
        let mut recorder = Recorder::default();
        let recorded =
            recorder.feed(b"\x1b]133;C;ls\x07a.txt\r\nb.txt\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ");
        assert_eq!(recorded.finished.len(), 1);
        let block = &recorded.finished[0];
        assert_eq!(block.command, "ls");
        assert_eq!(block.exit, Some(0));
        assert_eq!(text(block), ["a.txt", "b.txt"]);
    }

    #[test]
    fn output_outside_commands_becomes_a_card() {
        let mut recorder = Recorder::default();
        // Startup output (.zshrc errors) would vanish with the hidden prompt.
        let start = recorder.feed(b"rc error\r\n\x1b]133;A\x07$ ");
        assert_eq!(start.finished.len(), 1);
        assert_eq!(start.finished[0].command, "");
        assert_eq!(text(&start.finished[0]), ["rc error"]);
        // So does a job notice printed between a command and the next prompt.
        recorder.feed(b"\x1b]133;C;true\x07\x1b]133;D;0\x07[1] done\r\n");
        let next = recorder.feed(A);
        assert_eq!(next.finished.len(), 1);
        assert_eq!(text(&next.finished[0]), ["[1] done"]);
    }

    #[test]
    fn blank_output_outside_commands_makes_no_card() {
        let mut recorder = Recorder::default();
        let recorded = recorder.feed(b"\r\n   \r\n\x1b]133;A\x07");
        assert!(recorded.finished.is_empty());
        recorder.feed(b"\x1b]133;C;true\x07\x1b]133;D;0\x07");
        assert!(recorder.feed(A).finished.is_empty());
    }

    #[test]
    fn only_a_prompt_mark_confirms_the_directory() {
        let mut recorder = Recorder::default();
        let ssh = b"\x1b]133;C;ssh h\x07\x1b]7;file://h/remote\x07";
        assert_eq!(recorder.feed(ssh).cwd, None);
        let back = b"\x1b]133;D;0\x07\x1b]7;file://mac/local\x07\x1b]133;A\x07";
        assert_eq!(recorder.feed(back).cwd.as_deref(), Some("/local"));
    }

    #[test]
    fn marks_without_this_terminals_token_are_ignored() {
        // A nested or remote shell's own marks must not drive the app.
        let marks = Scanner::with_token(b"k".to_vec()).feed(
            b"\x1b]133;A\x07\x1b]133;A;x\x07\x1b]133;C;kk;no\x07\
              \x1b]133;A;k\x07\x1b]133;C;k;ls -l\x07\x1b]133;D;k;0\x07",
        );
        let marks: Vec<_> = marks.into_iter().map(|(_, mark)| mark).collect();
        assert_eq!(
            marks,
            [
                Mark::Prompt,
                Mark::Command("ls -l".into()),
                Mark::Done(Some(0))
            ]
        );
    }

    #[test]
    fn marks_move_the_shell_between_prompt_and_running() {
        let mut recorder = Recorder::default();
        assert_eq!(recorder.feed(b"motd\r\n").phase, None);
        assert_eq!(recorder.feed(A).phase, Some(Phase::Prompt));
        assert_eq!(
            recorder.feed(b"\x1b]133;C;vim\x07").phase,
            Some(Phase::Running)
        );
        assert_eq!(
            recorder.feed(b"\x1b]133;D;0\x07\x1b]133;A\x07").phase,
            Some(Phase::Prompt)
        );
    }

    #[test]
    fn output_keeps_its_colour_and_weight() {
        let mut recorder = Recorder::default();
        recorder.feed(b"\x1b]133;C;make\x07ok \x1b[1;31mfail\x1b[0m\r\n");
        let block = recorder.feed(b"\x1b]133;D;1\x07").finished.remove(0);
        assert_eq!(block.exit, Some(1));
        assert_eq!(
            block.lines,
            [vec![
                Run {
                    text: "ok ".into(),
                    fg: Color::Named(NamedColor::Foreground),
                    bold: false
                },
                Run {
                    text: "fail".into(),
                    fg: Color::Named(NamedColor::Red),
                    bold: true
                },
            ]]
        );
    }

    #[test]
    fn carriage_returns_redraw_the_line_like_a_terminal() {
        let mut recorder = Recorder::default();
        recorder.feed(b"\x1b]133;C;dl\x0710%\r50%\r100%\r\n");
        let block = recorder.feed(b"\x1b]133;D;0\x07").finished.remove(0);
        assert_eq!(text(&block), ["100%"]);
    }

    #[test]
    fn an_end_without_a_start_is_ignored() {
        let mut recorder = Recorder::default();
        assert_eq!(recorder.feed(b"boot\r\n\x1b]133;D;0\x07").finished, vec![]);
    }

    #[test]
    fn a_new_command_closes_one_that_never_ended() {
        let mut recorder = Recorder::default();
        let recorded = recorder.feed(b"\x1b]133;C;ssh h\x07remote\r\n\x1b]133;C;ls\x07");
        assert_eq!(recorded.finished.len(), 1);
        assert_eq!(recorded.finished[0].command, "ssh h");
        assert_eq!(recorded.finished[0].exit, None);
        assert_eq!(text(&recorded.finished[0]), ["remote"]);
    }

    #[test]
    fn a_command_with_no_output_has_no_lines() {
        let mut recorder = Recorder::default();
        let block = recorder
            .feed(b"\x1b]133;C;true\x07\x1b]133;D;0\x07")
            .finished
            .remove(0);
        assert!(block.lines.is_empty());
    }

    #[test]
    fn a_blocks_text_says_what_was_dropped_above_it() {
        let mut recorder = Recorder::default();
        recorder.feed(b"\x1b]133;C;seq\x07");
        for n in 0..=MAX_LINES {
            recorder.feed(format!("{n}\r\n").as_bytes());
        }
        let block = recorder.feed(b"\x1b]133;D;0\x07").finished.remove(0);
        assert!(
            block.text().starts_with("… 1 earlier lines\n1\n2\n"),
            "{}",
            block.text()
        );
    }

    #[test]
    fn a_command_mark_is_percent_decoded() {
        let marks = Scanner::default().feed(b"\x1b]133;C;ls \\%0A/tmp 50%25\x07");
        assert_eq!(marks, vec![(26, Mark::Command("ls \\\n/tmp 50%".into()))]);
    }

    #[test]
    fn a_blocks_output_is_its_lines_as_plain_text() {
        let mut recorder = Recorder::default();
        recorder.feed(b"\x1b]133;C;make\x07ok \x1b[31mfail\x1b[0m\r\n\r\nend\r\n");
        let block = recorder.feed(b"\x1b]133;D;1\x07").finished.remove(0);
        assert_eq!(block.output(), "ok fail\n\nend");
    }

    #[test]
    fn a_long_line_stays_one_line() {
        let long = "x".repeat(500);
        let mut recorder = Recorder::default();
        recorder.feed(format!("\x1b]133;C;cat\x07{long}\r\n").as_bytes());
        let block = recorder.feed(b"\x1b]133;D;0\x07").finished.remove(0);
        assert_eq!(text(&block), [long]);
    }

    #[test]
    fn a_long_output_keeps_its_last_lines() {
        let mut recorder = Recorder::default();
        recorder.feed(b"\x1b]133;C;seq\x07");
        for n in 0..MAX_LINES + 5 {
            recorder.feed(format!("{n}\r\n").as_bytes());
        }
        let block = recorder.feed(b"\x1b]133;D;0\x07").finished.remove(0);
        assert_eq!(block.lines.len(), MAX_LINES);
        assert_eq!(block.omitted, 5);
        assert_eq!(text(&block)[0], "5");
    }

    /// A reader that hands out fixed chunks, like a PTY.
    struct Chunks(Vec<Vec<u8>>);

    impl Read for Chunks {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            // Like a PTY: as much as fits, the rest on the next read.
            let n = self.0[0].len().min(buf.len());
            buf[..n].copy_from_slice(&self.0[0][..n]);
            self.0[0].drain(..n);
            if self.0[0].is_empty() {
                self.0.remove(0);
            }
            Ok(n)
        }
    }

    fn read_all(observer: &mut Observer<Chunks>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            let n = observer.read(&mut buf).unwrap();
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&buf[..n]);
        }
    }

    #[test]
    fn the_observer_passes_output_through_unchanged() {
        let blocks = Arc::new(Mutex::new(Shared::default()));
        let chunks = vec![b"\x1b]0;t\x07hola".to_vec(), b"\r\n".to_vec()];
        let mut observer = Observer::new(Chunks(chunks), blocks.clone(), Some(Vec::new()));
        assert_eq!(read_all(&mut observer), b"\x1b]0;t\x07hola\r\n");
        assert!(blocks.lock().unwrap().blocks.is_empty());
    }

    #[test]
    fn the_observer_shares_the_phase_and_directory() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let chunk = b"\x1b]7;file://h/tmp\x07\x1b]133;A\x07".to_vec();
        let mut observer = Observer::new(Chunks(vec![chunk]), shared.clone(), Some(Vec::new()));
        read_all(&mut observer);
        let shared = shared.lock().unwrap();
        assert_eq!(shared.phase, Phase::Prompt);
        assert_eq!(shared.cwd.as_deref(), Some("/tmp"));
    }

    #[test]
    fn a_shell_without_hooks_is_passed_through_unrecorded() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let chunks = vec![b"\x1b]133;C;ls\x07a\r\n\x1b]133;D;0\x07".to_vec()];
        let mut observer = Observer::new(Chunks(chunks), shared.clone(), None);
        assert_eq!(
            read_all(&mut observer),
            b"\x1b]133;C;ls\x07a\r\n\x1b]133;D;0\x07"
        );
        assert_eq!(*shared.lock().unwrap(), Shared::default());
    }

    #[test]
    fn taking_the_state_drains_what_changed_and_keeps_the_phase() {
        let mut shared = Shared {
            blocks: vec![],
            phase: Phase::Prompt,
            cwd: Some("/tmp".into()),
            marked: true,
        };
        let taken = shared.take();
        assert_eq!((taken.cwd.as_deref(), taken.marked), (Some("/tmp"), true));
        assert_eq!(
            shared,
            Shared {
                phase: Phase::Prompt,
                ..Shared::default()
            }
        );
    }

    #[test]
    fn the_observer_hands_finished_blocks_over() {
        let blocks = Arc::new(Mutex::new(Shared::default()));
        let chunks = vec![
            b"\x1b]133;C;false\x07".to_vec(),
            b"\x1b]133;D;1\x07".to_vec(),
        ];
        let mut observer = Observer::new(Chunks(chunks), blocks.clone(), Some(Vec::new()));
        read_all(&mut observer);
        let blocks = &blocks.lock().unwrap().blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(
            (blocks[0].command.as_str(), blocks[0].exit),
            ("false", Some(1))
        );
    }
}
