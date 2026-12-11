//! Prompts and output for commands. Questions go to stderr so that stdout
//! carries only a command's results.

use crate::tui::{prompt, widgets::printable};
use anyhow::{Context, Result, bail, ensure};
use std::io::{self, BufRead, IsTerminal, Write};
use unicode_width::UnicodeWidthStr;
use zeroize::Zeroizing;

pub struct Console {
    input: Box<dyn BufRead>,
    output: Box<dyn Write>,
    interactive: bool,
    /// Whether full-screen prompts can be shown.
    terminal: bool,
}

impl Console {
    /// Use stdin and stderr. `SENSEI_INTERACTIVE=1` allows prompts
    /// when stdin is not a terminal.
    pub fn new() -> Self {
        let typed = io::stdin().is_terminal();
        Self {
            terminal: typed && io::stderr().is_terminal(),
            interactive: typed
                || std::env::var_os("SENSEI_INTERACTIVE").is_some_and(|value| value == "1"),
            input: Box::new(io::stdin().lock()),
            output: Box::new(io::stderr()),
        }
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive
    }

    fn read_line(&mut self) -> Result<String> {
        self.output.flush()?;
        let mut line = String::new();
        let count = self
            .input
            .read_line(&mut line)
            .context("Cannot read input")?;
        ensure!(count > 0, "No input received");
        Ok(line.trim().into())
    }

    /// Ask for a line of text. An empty answer means `default`.
    pub fn ask(&mut self, question: &str, default: &str) -> Result<String> {
        ensure!(self.interactive, "An answer needs a terminal: {question}");
        if self.terminal {
            return prompt::line(question, default);
        }
        write!(
            self.output,
            "{} [{}]: ",
            printable(question),
            printable(default)
        )?;
        let answer = self.read_line()?;
        Ok(if answer.is_empty() {
            default.into()
        } else {
            answer
        })
    }

    /// Read a single token. A terminal asks inline. A pipe supplies the text.
    pub fn read_token(&mut self, question: &str) -> Result<Zeroizing<String>> {
        if self.terminal {
            return prompt::token(question);
        }
        self.read_text(question)
    }

    /// Read text to store: from a hidden prompt, or everything piped in.
    pub fn read_text(&mut self, question: &str) -> Result<Zeroizing<String>> {
        if self.terminal {
            return prompt::secret(question);
        }
        let mut data = Zeroizing::new(vec![]);
        self.input
            .read_to_end(&mut data)
            .context("Cannot read input")?;
        let text = std::str::from_utf8(&data)
            .context("Text must be valid UTF-8; store binary data as a file instead")?;
        Ok(Zeroizing::new(text.into()))
    }

    /// Ask a yes or no question. Enter means yes.
    pub fn confirm(&mut self, question: &str) -> Result<bool> {
        ensure!(self.interactive, "Confirmation needs a terminal");
        write!(self.output, "{question} [Y/n]: ")?;
        Ok(matches!(
            self.read_line()?.to_ascii_lowercase().as_str(),
            "" | "y" | "yes"
        ))
    }

    /// Ask for one of `options`, returning its index.
    pub fn choose(&mut self, prompt: &str, options: &[String]) -> Result<usize> {
        ensure!(
            self.interactive,
            "{prompt}: a choice is needed, but the terminal is not interactive. Use command options instead"
        );
        ensure!(!options.is_empty(), "There is nothing to choose from");
        if self.terminal {
            let index = prompt::choose(prompt, options)?;
            writeln!(self.output, "{prompt}: {}", printable(&options[index]))?;
            return Ok(index);
        }
        writeln!(self.output, "{prompt}:")?;
        for (index, option) in options.iter().enumerate() {
            writeln!(self.output, "  {}) {}", index + 1, printable(option))?;
        }
        for _ in 0..3 {
            write!(self.output, "Enter a number [1-{}]: ", options.len())?;
            if let Ok(number) = self.read_line()?.parse::<usize>() {
                if (1..=options.len()).contains(&number) {
                    return Ok(number - 1);
                }
            }
            writeln!(self.output, "Not one of the choices.")?;
        }
        bail!("No valid choice was made")
    }

    pub fn info(&mut self, text: &str) {
        let _ = writeln!(self.output, "{}", printable(text));
    }
}

/// Print rows as aligned columns.
pub fn print_table(rows: &[Vec<String>]) -> Result<()> {
    let columns = rows.first().map_or(0, Vec::len);
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| row.iter().map(|cell| printable(cell)).collect())
        .collect();
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            rows.iter()
                .map(|row| row[column].width())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for row in &rows {
        for (column, cell) in row.iter().enumerate() {
            text.push_str(cell);
            if column + 1 < columns {
                text.push_str(&" ".repeat(widths[column] - cell.width() + 2));
            }
        }
        text.push('\n');
    }
    print(text.as_bytes())
}

/// Write to stdout, accepting a reader such as `head` that stops early.
pub fn print(data: &[u8]) -> Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout.write_all(data).and_then(|()| stdout.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console(input: &'static str, interactive: bool) -> Console {
        Console {
            input: Box::new(input.as_bytes()),
            output: Box::new(io::sink()),
            interactive,
            terminal: false,
        }
    }

    #[test]
    fn choices_retry_then_give_up() {
        let options = ["a".to_string(), "b".to_string()];
        assert_eq!(console("x\n3\n2\n", true).choose("?", &options).unwrap(), 1);
        for input in ["0\n9\nx\n1\n", ""] {
            assert!(console(input, true).choose("?", &options).is_err());
        }
        let error = console("1\n", false).choose("Pick", &options).unwrap_err();
        assert!(error.to_string().contains("not interactive"));
    }

    #[test]
    fn confirmation_defaults_to_yes_but_not_at_end_of_input() {
        for (input, yes) in [
            ("\n", true),
            ("Y\n", true),
            ("n\n", false),
            ("what\n", false),
        ] {
            assert_eq!(console(input, true).confirm("?").unwrap(), yes, "{input}");
        }
        assert!(console("", true).confirm("?").is_err());
        assert!(console("y\n", false).confirm("?").is_err());
    }

    #[test]
    fn answers_and_piped_text() {
        assert_eq!(console("\n", true).ask("To", "./x").unwrap(), "./x");
        assert_eq!(console(" y \n", true).ask("To", "./x").unwrap(), "y");
        assert!(console("y\n", false).ask("To", "./x").is_err());
        let text = console("a\r\nb\n\n", false).read_text("?").unwrap();
        assert_eq!(*text, "a\r\nb\n\n");
        let token = console("secret-token\n", false).read_token("?").unwrap();
        assert_eq!(*token, "secret-token\n");
    }
}
