//! Prompts for the `sensei secrets` commands. Questions go to stderr so that
//! stdout carries only a command's results.

use super::provider::SetupUi;
use anyhow::{Context, Result, bail, ensure};
use std::io::{self, BufRead, IsTerminal, Write};

pub struct Console {
    input: Box<dyn BufRead>,
    output: Box<dyn Write>,
    interactive: bool,
}

impl Console {
    /// Use stdin and stderr. `SENSEI_SECRETS_INTERACTIVE=1` allows prompts
    /// when stdin is not a terminal.
    pub fn new() -> Self {
        Self {
            interactive: io::stdin().is_terminal()
                || std::env::var_os("SENSEI_SECRETS_INTERACTIVE").is_some_and(|value| value == "1"),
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

    /// Ask a yes or no question. Enter means yes.
    pub fn confirm(&mut self, question: &str) -> Result<bool> {
        ensure!(self.interactive, "Confirmation needs a terminal");
        write!(self.output, "{question} [Y/n]: ")?;
        Ok(matches!(
            self.read_line()?.to_ascii_lowercase().as_str(),
            "" | "y" | "yes"
        ))
    }
}

impl Default for Console {
    fn default() -> Self {
        Self::new()
    }
}

impl SetupUi for Console {
    fn choose(&mut self, prompt: &str, options: &[String]) -> Result<usize> {
        ensure!(
            self.interactive,
            "{prompt}: a choice is needed, but the terminal is not interactive. Use command options instead"
        );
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

    fn info(&mut self, text: &str) {
        let _ = writeln!(self.output, "{}", printable(text));
    }
}

/// Vault text can hold control characters that would disturb the terminal.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console(input: &'static str, interactive: bool) -> Console {
        Console {
            input: Box::new(input.as_bytes()),
            output: Box::new(io::sink()),
            interactive,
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
    fn control_characters_are_not_printed() {
        assert_eq!(printable("a\x1b[31m\nb"), "a [31m b");
    }
}
