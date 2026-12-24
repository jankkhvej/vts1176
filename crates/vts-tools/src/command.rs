//! Other programs.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::{Failed, Result};

/// Run a program and return what it printed. Its messages are shown if it fails.
pub fn run<A: AsRef<OsStr>>(program: &str, args: &[A]) -> Result<Vec<u8>> {
    run_in(Path::new("."), program, args)
}

/// The same in another directory.
pub fn run_in<A: AsRef<OsStr>>(directory: &Path, program: &str, args: &[A]) -> Result<Vec<u8>> {
    let mut command = Command::new(program);
    command.args(args).current_dir(directory);
    let done = command.stdin(Stdio::null()).output();
    finish(
        &command,
        done.map_err(|e| Failed(format!("{program}: {e}")))?,
    )
}

/// The same for a program that prints text; without white space at the end.
pub fn text<A: AsRef<OsStr>>(program: &str, args: &[A]) -> Result<String> {
    printed(program, run(program, args)?)
}

/// The same with something to read.
pub fn text_from(input: &[u8], program: &str, args: &[&str]) -> Result<String> {
    let mut command = Command::new(program);
    command.args(args);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Failed(format!("{program}: {e}")))?;
    // None of these programs prints before it has read everything, so this cannot block.
    let written = child.stdin.take().map(|mut pipe| pipe.write_all(input));
    let out = finish(&command, child.wait_with_output()?)?;
    written.transpose()?;
    printed(program, out)
}

/// The SHA-256 sum of a file, in hexadecimal.
pub fn sha256(path: &Path) -> Result<String> {
    let said = text("shasum", &[Path::new("-a"), Path::new("256"), path])?;
    Ok(said.split(' ').next().unwrap_or("").into())
}

/// The same for many files.
pub fn sha256_all(files: &[PathBuf]) -> Result<Vec<String>> {
    let mut sums = vec![];
    // Not more names than fit on a command line.
    for files in files.chunks(500) {
        let options = ["-a", "256"].map(Path::new);
        let names: Vec<&Path> = options
            .into_iter()
            .chain(files.iter().map(|f| &**f))
            .collect();
        let said = text("shasum", &names)?;
        // A name with a line break is written in another way.
        let good = |(line, file): (&str, &PathBuf)| {
            let (sum, name) = line.split_once("  ")?;
            (sum.len() == 64 && Path::new(name) == file).then(|| sum.to_string())
        };
        let read: Option<Vec<String>> = said.lines().zip(files).map(good).collect();
        let read = read.filter(|read| read.len() == files.len());
        sums.extend(read.ok_or("shasum printed something else than sums")?);
    }
    Ok(sums)
}

fn finish(command: &Command, done: Output) -> Result<Vec<u8>> {
    if done.status.success() {
        return Ok(done.stdout);
    }
    let (out, err) = (
        String::from_utf8_lossy(&done.stdout),
        String::from_utf8_lossy(&done.stderr),
    );
    Err(Failed(format!("{command:?}: {}\n{err}{out}", done.status)))
}

fn printed(program: &str, out: Vec<u8>) -> Result<String> {
    let text = String::from_utf8(out).map_err(|_| Failed(format!("{program} printed no UTF-8")))?;
    Ok(text.trim_end().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_input_and_failure() {
        assert_eq!(text("echo", &["a", "b"]).unwrap(), "a b");
        assert_eq!(text_from(b"in\n", "cat", &[]).unwrap(), "in");
        let failed = run("sh", &["-c", "echo out; echo why >&2; exit 3"])
            .unwrap_err()
            .0;
        assert!(failed.contains("exit status: 3\nwhy\nout\n"), "{failed}");
        assert!(run("no such program", &[""; 0]).is_err());
    }
}
