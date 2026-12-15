//! A block handed to the agent: the command, how it ended and its output,
//! ahead of the user's question.

use iced_term::blocks::Block;

/// Asked when the user sends a block with no question of their own.
pub const DEFAULT_QUESTION: &str = "Explica este resultado y, si falló, por qué y cómo arreglarlo.";

/// The block as context for the agent.
pub fn context(block: &Block) -> String {
    let head = match (block.command.as_str(), block.exit) {
        ("", _) => "Salida del shell (fuera de un comando)".to_owned(),
        (command, Some(code)) => {
            format!("Comando en la terminal: `{command}` (código de salida {code})")
        }
        (command, None) => format!("Comando en la terminal: `{command}` (sin código de salida)"),
    };
    if block.lines.is_empty() {
        return format!("{head}\n\nSalida: (vacía)");
    }
    let omitted = match block.omitted {
        0 => String::new(),
        n => format!(" (se omiten las {n} primeras líneas)"),
    };
    format!("{head}\n\nSalida{omitted}:\n```\n{}\n```", block.output())
}

/// The prompt: the block, then the question (or [`DEFAULT_QUESTION`]).
pub fn prompt(context: &str, question: &str) -> String {
    let question = match question.trim() {
        "" => DEFAULT_QUESTION,
        question => question,
    };
    format!("{context}\n\n{question}")
}

#[cfg(test)]
mod tests {
    use iced_term::blocks::{Ansi, NamedColor, Run};

    use super::*;

    fn block(command: &str, exit: Option<i32>, lines: &[&str]) -> Block {
        let run = |text: &str| Run {
            text: text.into(),
            fg: Ansi::Named(NamedColor::Foreground),
            bold: false,
        };
        Block {
            command: command.into(),
            exit,
            lines: lines.iter().map(|l| vec![run(l)]).collect(),
            omitted: 0,
        }
    }

    #[test]
    fn a_command_block_gives_its_line_code_and_output() {
        let text = context(&block("ls /no", Some(1), &["ls: /no: No such file"]));
        assert_eq!(
            text,
            "Comando en la terminal: `ls /no` (código de salida 1)\n\nSalida:\n```\nls: /no: No such file\n```"
        );
    }

    #[test]
    fn output_outside_commands_and_unknown_codes_say_so() {
        let shell = context(&block("", None, &["rc error"]));
        assert_eq!(
            shell,
            "Salida del shell (fuera de un comando)\n\nSalida:\n```\nrc error\n```"
        );
        let cut = context(&block("ssh h", None, &[]));
        assert_eq!(
            cut,
            "Comando en la terminal: `ssh h` (sin código de salida)\n\nSalida: (vacía)"
        );
    }

    #[test]
    fn dropped_lines_are_mentioned() {
        let mut long = block("seq 300", Some(0), &["101"]);
        long.omitted = 100;
        assert!(context(&long).contains("(se omiten las 100 primeras líneas)"));
    }

    #[test]
    fn the_question_follows_the_block_or_a_default_one() {
        assert_eq!(prompt("CTX", "  ¿por qué?  "), "CTX\n\n¿por qué?");
        assert_eq!(prompt("CTX", " "), format!("CTX\n\n{DEFAULT_QUESTION}"));
    }
}
