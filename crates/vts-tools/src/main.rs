//! The commands, see `USAGE`.

#![expect(clippy::print_stdout, reason = "these are tools for a terminal")]

use std::env;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use vts_tools::vendor::Repository;
use vts_tools::{Failed, Result, advisories, board, card, probe, qemu, release, root, suite};

const USAGE: &str = "\
usage: cargo run -p vts-tools -- COMMAND

  boot [--cmdline \"vts.mode=...\"] [--image FILE] [QEMU OPTIONS]
      Boot target/kernel.img in QEMU, with the serial console on this terminal.
      Quit with Ctrl-A, then X. All other options go to QEMU, for example
      -d int,guest_errors
  test [--release] [--image FILE] [--jobs N] [--repeat N] [--log] [NAME...]
      Test target/kernel.img in QEMU: all tests or only the ones named, 4 at a
      time. With --log also the console of those that pass. --list shows the names.
      With --release the kernel of a release, target/kernel-release.img, which has
      no tests of its own
  card IMAGE DIRECTORY [MEGABYTES]
      Make the image of an SD card with macOS's own tools: a partition table and
      a FAT32 volume with the contents of a directory (512 MB)
  release FIRMWARE [OUT]
      Make the files of a release from target/kernel-release.img, see `make release`
  vendor [--tree | --check]
      Vendor all crates again, write cargo-tree.txt and check the audits and
      third_party/. With --tree only write cargo-tree.txt, with --check only check
      (both offline). See `make vendor`
  advisories [--offline]
      Look for our dependencies and forks in today's RustSec advisories and the
      crates.io index. Offline only in the last copy of the advisories
  board --address ADDRESS[:PORT] --key FILE --out RESULTS [--minutes N] [-- PROBE OPTIONS]
      An SSH host that examines the terminal on a real board, for an hour on port
      2276 of this address. FILE is a key for the test, made if it is not there:
      put the line that is printed into cmdline.txt and throw the key away after
      it. Once the results are complete, connections go to this computer's own
      SSH server
  probe RESULTS [--idle SECONDS] [--typing SECONDS]
      What the host starts in the session: examine the terminal it runs in, with a
      pause (25 s) and two lines to type (90 s each, 0 for none)";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some((command, args)) = args.split_first() else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let result = match command.as_str() {
        "boot" => boot(args),
        "test" => test(args),
        "card" => make_card(args),
        "release" => release(args),
        "vendor" => vendor(args),
        "advisories" => advisories(args),
        "board" => board(args),
        "probe" => probe(args),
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

fn test(args: &[String]) -> Result<ExitCode> {
    let (mut image, mut jobs, mut repeat, mut logs) =
        (qemu::default_image(), suite::PARALLEL, 1, false);
    let release = args.iter().any(|arg| arg == "--release");
    let mut cases = if release {
        image = qemu::release_image();
        suite::for_release()
    } else {
        suite::all()
    };
    let mut names: Vec<&String> = vec![];
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| Failed(format!("{arg} needs a value")))
        };
        let number = |text: &str| match text.parse() {
            Ok(n @ 1..) => Ok(n),
            _ => Err(Failed(format!("{arg}: {text} is not a number from 1 on"))),
        };
        match arg.as_str() {
            "--image" => image = PathBuf::from(value()?),
            "--jobs" => jobs = number(value()?)?,
            "--repeat" => repeat = number(value()?)?,
            "--log" => logs = true,
            "--release" => {}
            "--list" => {
                cases
                    .iter()
                    .for_each(|case| println!("{:20} {}", case.name, case.title));
                return Ok(ExitCode::SUCCESS);
            }
            _ => names.push(arg),
        }
    }
    if let Some(unknown) = names
        .iter()
        .find(|name| !cases.iter().any(|case| case.name == **name))
    {
        return Err(format!("no test {unknown}, see --list").into());
    }
    if !names.is_empty() {
        cases.retain(|case| names.iter().any(|name| *name == case.name));
    }
    let passed = suite::run(&cases, repeat, jobs, logs, &image);
    Ok(if passed {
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

fn vendor(args: &[String]) -> Result<ExitCode> {
    let repository = Repository(root());
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => repository.vendor()?,
        ["--tree"] => repository.write_tree()?,
        ["--check"] => repository.check()?,
        _ => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn advisories(args: &[String]) -> Result<ExitCode> {
    let offline = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => false,
        ["--offline"] => true,
        _ => return Err(USAGE.into()),
    };
    advisories::check(root(), offline)?;
    Ok(ExitCode::SUCCESS)
}

fn board(args: &[String]) -> Result<ExitCode> {
    let end = args.iter().position(|arg| arg == "--");
    let (args, probe) = args.split_at(end.unwrap_or(args.len()));
    let (mut address, mut key, mut out, mut minutes) = (None, None, None, 60);
    for pair in args.chunks(2) {
        let [name, value] = pair else {
            return Err(USAGE.into());
        };
        match name.as_str() {
            "--address" => address = Some(address_of(value)?),
            "--key" => key = Some(PathBuf::from(value)),
            "--out" => out = Some(PathBuf::from(value)),
            "--minutes" => minutes = value.parse().map_err(|_| USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let (Some(address), Some(key), Some(out)) = (address, key, out) else {
        return Err(USAGE.into());
    };
    let probed = board::host(&board::Options {
        address,
        key,
        out,
        time: Duration::from_secs(minutes * 60),
        probe: probe.iter().skip(1).cloned().collect(),
    })?;
    Ok(if probed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// With or without a port.
fn address_of(text: &str) -> Result<SocketAddr> {
    let address = text.parse().or_else(|_| {
        let address = text.parse::<IpAddr>();
        address.map(|address| SocketAddr::from((address, 2276)))
    });
    address.map_err(|_| format!("{text} is no address such as 192.0.2.1 or 192.0.2.1:2276").into())
}

fn probe(args: &[String]) -> Result<ExitCode> {
    let Some((out, args)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let (mut idle, mut typing) = (25, 90);
    for pair in args.chunks(2) {
        match pair {
            [name, value] if name == "--idle" => idle = value.parse().map_err(|_| USAGE)?,
            [name, value] if name == "--typing" => typing = value.parse().map_err(|_| USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    probe::run(&probe::Options {
        out: PathBuf::from(out),
        idle: Duration::from_secs(idle),
        typing: Duration::from_secs(typing),
    })?;
    Ok(ExitCode::SUCCESS)
}
