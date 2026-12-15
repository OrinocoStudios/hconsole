//! Command blocks (not in upstream iced_term). The shell hooks print OSC 133
//! marks: `A` before each prompt, `C;<command>` when a command starts and
//! `D;<exit>` when it ends. A [`Recorder`] runs each command's output through
//! its own small terminal and keeps the result as a [`Block`]. An
//! [`Observer`] does that on the PTY's reader, before alacritty sees the
//! bytes, and clears the live terminal at each prompt so it only shows the
//! current one.

use std::io::{self, Read};
use std::sync::{Arc, Mutex, PoisonError};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
/// The colour types a [`Run`] carries, for callers that map them.
pub use alacritty_terminal::vte::ansi::{Color as Ansi, NamedColor, Rgb};
use alacritty_terminal::vte::ansi::{Color, Processor};

/// Moves home and clears the screen and scrollback.
pub const CLEAR: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";

/// The most lines a block keeps; a longer output keeps its end.
pub const MAX_LINES: usize = 2000;

/// A shell mark, as the hooks print it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    /// `A`: a prompt starts.
    Prompt,
    /// `C;<command>`: the command line starts running.
    Command(String),
    /// `D;<exit>`: the command ended, with its exit code if the shell gave one.
    Done(Option<i32>),
}

const PREFIX: &[u8] = b"133;";
/// Longer OSC bodies are not ours (a command line is far shorter).
const MAX_OSC: usize = 4096;

/// Finds marks in the PTY's output, even when one is split across reads.
#[derive(Debug, Default)]
pub struct Scanner {
    state: State,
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
    /// The marks that end in `chunk`, each with the offset just past it.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<(usize, Mark)> {
        let mut marks = Vec::new();
        for (at, &byte) in chunk.iter().enumerate() {
            self.state = match (std::mem::take(&mut self.state), byte) {
                // `ESC ]` also starts a new OSC inside an unterminated one.
                (State::Esc | State::OscEsc(_), b']') => State::Osc(Vec::new()),
                (State::Osc(body), 0x07) | (State::OscEsc(body), b'\\') => {
                    marks.extend(parse(&body).map(|mark| (at + 1, mark)));
                    State::Ground
                }
                (State::Osc(body), 0x1b) => State::OscEsc(body),
                (State::Osc(mut body), byte) => {
                    body.push(byte);
                    // Drop out early from OSCs that are not ours.
                    let ours = body.starts_with(PREFIX) || PREFIX.starts_with(&body);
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

/// The mark an OSC body stands for, if it is one of ours.
fn parse(body: &[u8]) -> Option<Mark> {
    let rest = body.strip_prefix(PREFIX)?;
    let (kind, payload) = match rest.split_first()? {
        (kind, []) => (*kind, None),
        (kind, [b';', payload @ ..]) => (*kind, Some(payload)),
        _ => return None,
    };
    let payload = payload.map(String::from_utf8_lossy);
    match kind {
        b'A' => Some(Mark::Prompt),
        b'C' => Some(Mark::Command(payload.unwrap_or_default().into_owned())),
        b'D' => Some(Mark::Done(
            payload.and_then(|code| code.trim().parse().ok()),
        )),
        _ => None,
    }
}

/// A run of text that shares one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub fg: Color,
    pub bold: bool,
}

/// One finished command and what it printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub command: String,
    pub exit: Option<i32>,
    pub lines: Vec<Vec<Run>>,
    /// Lines dropped from the start of a long output.
    pub omitted: usize,
}

/// What one chunk of output produced.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    pub finished: Vec<Block>,
    /// Offset just past the last prompt mark in the chunk.
    pub prompt_at: Option<usize>,
}

/// Turns the PTY's output into blocks.
#[derive(Default)]
pub struct Recorder {
    scanner: Scanner,
    running: Option<Running>,
    /// A command ended since the last prompt: its output is in a block, so
    /// the next prompt may clear the screen. Startup output, and prompts
    /// after an empty Enter, stay.
    finished_since_prompt: bool,
}

impl Recorder {
    pub fn feed(&mut self, chunk: &[u8]) -> Recorded {
        let mut recorded = Recorded::default();
        let mut start = 0;
        for (end, mark) in self.scanner.feed(chunk) {
            if let Some(running) = &mut self.running {
                running.feed(&chunk[start..end]);
            }
            start = end;
            match mark {
                Mark::Prompt => {
                    if std::mem::take(&mut self.finished_since_prompt) {
                        recorded.prompt_at = Some(end);
                    }
                }
                Mark::Command(command) => {
                    // A command that never ended (ssh, a nested shell) ends here.
                    recorded
                        .finished
                        .extend(self.running.take().map(|r| r.finish(None)));
                    self.running = Some(Running::new(command));
                }
                Mark::Done(exit) => {
                    if let Some(running) = self.running.take() {
                        recorded.finished.push(running.finish(exit));
                        self.finished_since_prompt = true;
                    }
                }
            }
        }
        if let Some(running) = &mut self.running {
            running.feed(&chunk[start..]);
        }
        recorded
    }
}

/// Columns of the terminal a block is recorded in. Wrapped lines are joined
/// back, so this only bounds memory, not line length.
const COLUMNS: usize = 200;
const SCREEN_LINES: usize = 24;

/// A command still running, with its own terminal for its output.
struct Running {
    command: String,
    term: Term<VoidListener>,
    parser: Processor,
    newlines: usize,
}

impl Running {
    fn new(command: String) -> Self {
        let config = Config {
            scrolling_history: MAX_LINES,
            ..Config::default()
        };
        let size = TermSize::new(COLUMNS, SCREEN_LINES);
        Self {
            command,
            term: Term::new(config, &size, VoidListener),
            parser: Processor::new(),
            newlines: 0,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.newlines += bytes.iter().filter(|&&b| b == b'\n').count();
        self.parser.advance(&mut self.term, bytes);
    }

    fn finish(self, exit: Option<i32>) -> Block {
        let mut lines = lines(&self.term);
        // Once history is full, lines fell off its top: count them by newline.
        let history_full = self.term.grid().history_size() >= MAX_LINES;
        let seen = if history_full {
            lines.len().max(self.newlines)
        } else {
            lines.len()
        };
        lines.drain(..lines.len().saturating_sub(MAX_LINES));
        Block {
            command: self.command,
            exit,
            omitted: seen - lines.len(),
            lines,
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

/// Wraps the PTY's reader: records blocks into `blocks` and clears the live
/// terminal right after each prompt mark.
pub struct Observer<R> {
    inner: R,
    recorder: Recorder,
    blocks: Arc<Mutex<Vec<Block>>>,
    /// Bytes already recorded that did not fit the last read.
    carry: Vec<u8>,
}

impl<R> Observer<R> {
    pub fn new(inner: R, blocks: Arc<Mutex<Vec<Block>>>) -> Self {
        Self {
            inner,
            recorder: Recorder::default(),
            blocks,
            carry: Vec::new(),
        }
    }
}

impl<R: Read> Read for Observer<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.carry.is_empty() {
            let n = self.carry.len().min(buf.len());
            buf[..n].copy_from_slice(&self.carry[..n]);
            self.carry.drain(..n);
            return Ok(n);
        }
        // Read less than asked, so the clear fits; a buffer too small for
        // that is read whole and the clear waits in `carry`.
        let room = match buf.len().checked_sub(CLEAR.len()) {
            Some(room) if room > 0 => room,
            _ => buf.len(),
        };
        let read = self.inner.read(&mut buf[..room])?;
        let recorded = self.recorder.feed(&buf[..read]);
        if !recorded.finished.is_empty() {
            let mut blocks = self.blocks.lock().unwrap_or_else(PoisonError::into_inner);
            blocks.extend(recorded.finished);
        }
        let Some(at) = recorded.prompt_at else {
            return Ok(read);
        };
        if read + CLEAR.len() > buf.len() {
            self.carry.extend_from_slice(CLEAR);
            self.carry.extend_from_slice(&buf[at..read]);
            return Ok(at);
        }
        buf.copy_within(at..read, at + CLEAR.len());
        buf[at..at + CLEAR.len()].copy_from_slice(CLEAR);
        Ok(read + CLEAR.len())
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

    use super::{Block, MarkedPty, Observer};

    impl MarkedPty {
        pub(crate) fn new(pty: Pty, blocks: Arc<Mutex<Vec<Block>>>) -> io::Result<Self> {
            // A second handle on the same PTY: reads go through the observer.
            let reader = Observer::new(pty.file().try_clone()?, blocks);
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
        block
            .lines
            .iter()
            .map(|line| line.iter().map(|r| r.text.as_str()).collect())
            .collect()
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
    fn scanner_reads_marks_without_payload() {
        let marks = Scanner::default().feed(b"\x1b]133;C\x07\x1b]133;D\x07");
        assert_eq!(
            marks,
            vec![(8, Mark::Command(String::new())), (16, Mark::Done(None))]
        );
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
        assert_eq!(recorded.prompt_at, Some(43));
    }

    #[test]
    fn only_a_prompt_after_a_finished_command_clears() {
        let mut recorder = Recorder::default();
        // Startup output (.zshrc errors) and empty Enters stay on screen.
        assert_eq!(
            recorder.feed(b"rc error\r\n\x1b]133;A\x07$ ").prompt_at,
            None
        );
        assert_eq!(recorder.feed(A).prompt_at, None);
        recorder.feed(b"\x1b]133;C;true\x07\x1b]133;D;0\x07");
        assert_eq!(recorder.feed(A).prompt_at, Some(A.len()));
        assert_eq!(recorder.feed(A).prompt_at, None);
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

    const RAN: &[u8] = b"\x1b]133;C;ls\x07a\r\n\x1b]133;D;0\x07";

    #[test]
    fn the_observer_clears_the_screen_right_after_a_prompt_mark() {
        let blocks = Arc::new(Mutex::new(Vec::new()));
        let chunk = [RAN, A, b"$ "].concat();
        let mut observer = Observer::new(Chunks(vec![chunk]), blocks);
        let expected = [RAN, A, CLEAR, b"$ "].concat();
        assert_eq!(read_all(&mut observer), expected);
    }

    #[test]
    fn the_observer_passes_output_through_unchanged() {
        let blocks = Arc::new(Mutex::new(Vec::new()));
        let chunks = vec![b"\x1b]0;t\x07hola".to_vec(), b"\r\n".to_vec()];
        let mut observer = Observer::new(Chunks(chunks), blocks.clone());
        assert_eq!(read_all(&mut observer), b"\x1b]0;t\x07hola\r\n");
        assert!(blocks.lock().unwrap().is_empty());
    }

    #[test]
    fn the_observer_hands_finished_blocks_over() {
        let blocks = Arc::new(Mutex::new(Vec::new()));
        let chunks = vec![
            b"\x1b]133;C;false\x07".to_vec(),
            b"\x1b]133;D;1\x07".to_vec(),
        ];
        let mut observer = Observer::new(Chunks(chunks), blocks.clone());
        read_all(&mut observer);
        let blocks = blocks.lock().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(
            (blocks[0].command.as_str(), blocks[0].exit),
            ("false", Some(1))
        );
    }

    #[test]
    fn the_observer_leaves_room_for_the_clear_in_small_buffers() {
        let blocks = Arc::new(Mutex::new(Vec::new()));
        let chunk = [RAN, A].concat();
        let mut observer = Observer::new(Chunks(vec![chunk.clone()]), blocks);
        let mut buf = vec![0u8; chunk.len() + CLEAR.len()];
        let n = observer.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], [RAN, A, CLEAR].concat());
    }

    #[test]
    fn a_full_buffer_still_reads_and_clears_in_order() {
        // Too small to hold the clear: it and what follows come on later reads.
        let blocks = Arc::new(Mutex::new(Vec::new()));
        let chunk = [RAN, A, b"$ "].concat();
        let mut observer = Observer::new(Chunks(vec![chunk]), blocks);
        let mut out = Vec::new();
        let mut buf = vec![0u8; 8];
        loop {
            let n = observer.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        assert_eq!(out, [RAN, A, CLEAR, b"$ "].concat());
    }
}
