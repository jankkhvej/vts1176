//! The setup menu in the terminal that this runs in, with a directory in place of the SD
//! card: `cargo run -p vts-setup --example menu -- DIRECTORY`.
//!
//! The settings are not used for anything here. They are printed when the menu closes.

#![expect(clippy::print_stdout, reason = "it draws in a terminal")]

use std::error::Error;
use std::fs;
use std::io::{ErrorKind, Read, Write, stdin, stdout};
use std::path::Path;
use std::process::Command;

use vts_crypto::random::Random;
use vts_files::{Done, Error as CardError, Job, Outcome};
use vts_setup::{Draft, Menu};

fn stty(args: &[&str]) -> Result<String, Box<dyn Error>> {
    let out = Command::new("stty")
        .args(args)
        .stdin(std::process::Stdio::inherit())
        .output()?;
    Ok(String::from_utf8(out.stdout)?)
}

/// `rows columns`, from stty.
fn size() -> Result<(u16, u16), Box<dyn Error>> {
    let text = stty(&["size"])?;
    let (rows, cols) = text.trim().split_once(' ').ok_or("no size")?;
    Ok((cols.parse()?, rows.parse()?))
}

fn work(card: &Path, job: Job) -> Outcome {
    let error = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => CardError::NO_FILE,
        _ => CardError::NO_CARD,
    };
    match job {
        Job::Read { path } => {
            let bytes = fs::read(card.join(path)).map_err(error)?;
            Ok(Done::Read(bytes.into()))
        }
        Job::Save {
            path,
            bytes,
            keep_old,
        } => {
            let new = card.join(&path);
            if keep_old && new.exists() {
                fs::rename(&new, card.join(path + ".bak")).map_err(error)?;
            }
            fs::write(new, &*bytes).map_err(error)?;
            Ok(Done::Saved)
        }
    }
}

/// Ready to use, from the computer's own random numbers.
fn random() -> Result<Random, Box<dyn Error>> {
    let mut source = fs::File::open("/dev/urandom")?;
    let mut random = Random::new();
    let word = || {
        let mut word = [0; 4];
        source.read_exact(&mut word).ok()?;
        Some(u32::from_ne_bytes(word))
    };
    let mut word = word;
    while random.poll(0, &mut word).is_none() {}
    Ok(random)
}

/// The length of the first key press in `bytes`: several can come at once.
fn key(bytes: &[u8]) -> usize {
    match bytes {
        [0x1b, b'[', rest @ ..] => {
            let end = rest.iter().position(|b| (0x40..0x7f).contains(b));
            end.map_or(bytes.len(), |end| end + 3)
        }
        [first, rest @ ..] if *first >= 0x80 => {
            1 + rest.iter().take_while(|b| **b & 0xc0 == 0x80).count()
        }
        _ => 1,
    }
}

fn run(card: &Path) -> Result<Draft, Box<dyn Error>> {
    let file = fs::read_to_string(card.join("terminal.toml")).unwrap_or_default();
    let mut menu = Menu::open(Draft::new(&file), size()?, "");
    let mut random = random()?;
    let mut bytes = [0; 256];
    loop {
        if let Some(text) = menu.take_text() {
            stdout().write_all(text.as_bytes())?;
            stdout().flush()?;
        }
        // Enough for a new key. The terminal does one such part per frame.
        for _ in 0..300 {
            menu.work(&mut random);
        }
        if let Some(job) = menu.take_job() {
            menu.job_done(work(card, job));
            continue;
        }
        if menu.is_closed() || menu.wants_restart() {
            return Ok(menu.into_draft());
        }
        let n = stdin().read(&mut bytes)?;
        if n == 0 {
            return Err("no more input".into());
        }
        let mut rest = &bytes[..n];
        while !rest.is_empty() {
            let (first, others) = rest.split_at(key(rest));
            menu.typed(first);
            rest = others;
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let card = std::env::args_os().nth(1).ok_or("usage: menu DIRECTORY")?;
    let before = stty(&["-g"])?;
    stty(&["raw", "-echo"])?;
    let draft = run(Path::new(&card));
    stty(&[before.trim()])?;
    print!("\x1b[0m\x1b[?7h\x1b[?25h\x1b[H\x1b[J");
    print!("{}", draft?.in_use());
    Ok(())
}
