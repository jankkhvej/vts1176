//! The commands, see `USAGE`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use vts_tools::{Failed, Result, card, qemu, release, root};

const USAGE: &str = "\
usage: cargo run -p vts-tools -- COMMAND

  boot [--cmdline \"vts.mode=...\"] [--image FILE] [QEMU OPTIONS]
      Boot target/kernel.img in QEMU, with the serial console on this terminal.
      Quit with Ctrl-A, then X. All other options go to QEMU, for example
      -d int,guest_errors
  card IMAGE DIRECTORY [MEGABYTES]
      Make the image of an SD card with macOS's own tools: a partition table and
      a FAT32 volume with the contents of a directory (512 MB)
  release FIRMWARE [OUT]
      Make the files of a release from target/kernel.img, see `make release`";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some((command, args)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let result = match command.as_str() {
        "boot" => boot(args),
        "card" => make_card(args),
        "release" => release(args),
        _ => Err(USAGE.into()),
    };
    result.unwrap_or_else(|Failed(why)| {
        eprintln!("{why}");
        ExitCode::FAILURE
    })
}

fn boot(args: &[String]) -> Result<ExitCode> {
    let (mut cmdline, mut image, mut options) = (String::new(), qemu::default_image(), vec![]);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        // Both `--name value` and `--name=value`.
        let (name, joined) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        if !matches!(name, "--cmdline" | "--image") {
            options.push(arg.clone());
            continue;
        }
        let value = joined.or_else(|| args.next().cloned());
        let value = value.ok_or_else(|| Failed(format!("{name} needs a value")))?;
        if name == "--image" {
            image = PathBuf::from(value);
        } else {
            cmdline = value;
        }
    }
    let status = qemu::interactive(&image, &cmdline, &options)?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn make_card(args: &[String]) -> Result<ExitCode> {
    let (image, directory, megabytes) = match args {
        [image, directory] => (image, directory, Ok(512)),
        [image, directory, megabytes] => (image, directory, megabytes.parse()),
        _ => return Err(USAGE.into()),
    };
    let megabytes = megabytes.map_err(|_| USAGE)?;
    card::make(Path::new(image), Path::new(directory), megabytes)?;
    Ok(ExitCode::SUCCESS)
}

fn release(args: &[String]) -> Result<ExitCode> {
    let (firmware, out) = match args {
        [firmware] => (firmware, root().join("target/release-files")),
        [firmware, out] => (firmware, PathBuf::from(out)),
        _ => return Err(USAGE.into()),
    };
    print!("{}", release::make(Path::new(firmware), &out)?);
    if release::changed()? {
        println!("Not for a release: there are changes that are not committed.");
    }
    Ok(ExitCode::SUCCESS)
}
