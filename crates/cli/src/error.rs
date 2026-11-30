//! What a command ends with when it fails: an exit code, a stable code for
//! `--json`, and the message in the person's language.

use std::fmt;

use serde_json::Value;

/// An API error answer (a non-2xx status).
pub const EXIT_API: i32 = 1;
/// A command line that doesn't make sense.
pub const EXIT_USAGE: i32 = 2;
/// Not signed in, or the sign-in ended.
pub const EXIT_AUTH: i32 = 3;
/// The network or the instance can't be reached.
pub const EXIT_NETWORK: i32 = 4;

/// A failed command.
#[derive(Debug)]
pub struct Error {
    /// The process exit code.
    pub exit: i32,
    /// A stable, untranslated reason, for `--json`.
    pub code: &'static str,
    /// What the person reads, in their language. Never holds a token.
    pub message: String,
    /// The problem document the instance answered with, if there was one.
    pub problem: Option<Value>,
}

impl Error {
    /// An error with `exit`, the stable `code` and the localized `message`.
    pub fn new(exit: i32, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            exit,
            code,
            message: message.into(),
            problem: None,
        }
    }

    /// The same error, carrying the instance's problem document.
    #[must_use]
    pub fn with_problem(mut self, problem: Value) -> Self {
        self.problem = Some(problem);
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// A command's result.
pub type Result<T> = std::result::Result<T, Error>;
