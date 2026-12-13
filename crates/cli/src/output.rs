//! What a command prints: data on standard output, notes and errors on
//! standard error, no colour unless a terminal wants it.

use std::io::Write;

use serde_json::Value;

/// The two output streams of a run.
pub struct Out {
    stdout: Box<dyn Write + Send>,
    stderr: Box<dyn Write + Send>,
    /// `--json`: stable machine output, never translated.
    pub json: bool,
    /// Whether standard output is a terminal.
    pub tty: bool,
    /// Whether to colour (a terminal, and `NO_COLOR` unset).
    pub colour: bool,
}

impl Out {
    /// Output over `stdout` and `stderr`.
    pub fn new(
        stdout: Box<dyn Write + Send>,
        stderr: Box<dyn Write + Send>,
        tty: bool,
        colour: bool,
    ) -> Self {
        Self {
            stdout,
            stderr,
            json: false,
            tty,
            colour,
        }
    }

    /// A line of data on standard output.
    pub fn line(&mut self, text: &str) {
        let _ = writeln!(self.stdout, "{text}");
    }

    /// A line for the person on standard error: progress, notes, errors.
    pub fn note(&mut self, text: &str) {
        let _ = writeln!(self.stderr, "{text}");
    }

    /// A JSON document on standard output: pretty on a terminal, compact
    /// otherwise and always under `--json`.
    pub fn data(&mut self, value: &Value) {
        let text = if self.tty && !self.json {
            serde_json::to_string_pretty(value)
        } else {
            serde_json::to_string(value)
        };
        if let Ok(text) = text {
            self.line(&text);
        }
    }

    /// `text` in red when colour is on.
    pub fn red(&self, text: &str) -> String {
        if self.colour {
            format!("\u{1b}[31m{text}\u{1b}[0m")
        } else {
            text.to_owned()
        }
    }

    /// `text` in bold, when data goes to a terminal that wants colour.
    pub fn bold(&self, text: &str) -> String {
        if self.tty && self.colour {
            format!("\u{1b}[1m{text}\u{1b}[0m")
        } else {
            text.to_owned()
        }
    }

    /// `text` in red, when data goes to a terminal that wants colour.
    pub fn alert(&self, text: &str) -> String {
        if self.tty && self.colour {
            format!("\u{1b}[31m{text}\u{1b}[0m")
        } else {
            text.to_owned()
        }
    }

    /// Flush both streams.
    pub fn flush(&mut self) {
        let _ = self.stdout.flush();
        let _ = self.stderr.flush();
    }
}
