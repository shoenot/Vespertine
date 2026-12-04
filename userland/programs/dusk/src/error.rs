use core::fmt::Display;

use vstd::Error;

use crate::sys::ShellResult;

#[derive(Debug)]
pub enum ShellError {
    InvalidToken,
    ExpectedToken,
    NoCursorPosition,
    TerminalError,
    CouldNotStartForeground,
    UnterminatedQuote(char),
}

impl Display for ShellError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ShellError::InvalidToken => write!(f, "DUSK: invalid token"),
            ShellError::ExpectedToken => write!(f, "DUSK: expected appropriate token"),
            ShellError::TerminalError => write!(f, "DUSK: terminal error"),
            ShellError::NoCursorPosition => write!(f, "DUSK: failure to get cursor position"),
            ShellError::CouldNotStartForeground => write!(f, "DUSK: failure to start foreground worker"),
            ShellError::UnterminatedQuote(c) => write!(f, "DUSK: unterminated {c} quote"),
        }
    }
}

pub fn pipeline_launch_error(e: Error) -> ShellResult { ShellResult::FailedToLaunch("pipeline".into(), e) }

pub fn launch_error(name: &str, e: Error) -> ShellResult { ShellResult::FailedToLaunch(name.into(), e) }
