//! Tools for work on the project, for the developer's computer (macOS). They use the
//! standard library and programs that are there anyway, and nothing of them gets into
//! `kernel.img`. `cargo run -p vts-tools` lists the commands; most of them have a target
//! in the `Makefile`.

#![expect(clippy::print_stdout, reason = "these are tools for a terminal")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::fmt;
use std::io;
use std::path::Path;

pub mod advisories;
pub mod board;
pub mod card;
pub mod command;
pub mod fat32;
pub mod lan;
pub mod pattern;
pub mod probe;
pub mod qemu;
pub mod release;
pub mod sshd;
pub mod suite;
pub mod temp;
pub mod value;
pub mod vendor;

/// Why something did not work, for the person at the keyboard.
#[derive(Debug, PartialEq, Eq)]
pub struct Failed(pub String);

/// What nearly every function here returns.
pub type Result<T> = std::result::Result<T, Failed>;

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for Failed {
    fn from(text: String) -> Failed {
        Failed(text)
    }
}

impl From<&str> for Failed {
    fn from(text: &str) -> Failed {
        Failed(text.into())
    }
}

impl From<io::Error> for Failed {
    fn from(error: io::Error) -> Failed {
        Failed(error.to_string())
    }
}

/// For errors about a file, which do not say which one.
pub fn at<T>(path: &Path, result: io::Result<T>) -> Result<T> {
    result.map_err(|e| Failed(format!("{}: {e}", path.display())))
}

/// The top of the repository.
pub fn root() -> &'static Path {
    // This crate lies two directories below it.
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).unwrap_or(here)
}
