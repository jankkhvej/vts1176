//! Our Rust dependencies against today's RustSec advisories.
//!
//! Every package from crates.io in `Cargo.lock`, and the releases that our forks in `crates/`
//! were made from (`FORKS`), are looked up in the RustSec database, a fresh copy of which goes
//! to `target/advisory-db`. For the crates we compile and the forks the crates.io index is also
//! asked whether the version was withdrawn ("yanked") or its checksum has changed.
//!
//! A finding in a crate we compile or have forked is a problem. Packages that are only stubs in
//! `vendor/` are never compiled, so findings there are only printed. Vulnerabilities, unsound
//! and unmaintained crates all count, as in `deny.toml`. A finding that does not concern us goes
//! into `IGNORE`, with the reason.
//!
//! Not covered: the C code in `third_party/`, the toolchain and its standard library.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::command::{run, text};
use crate::value::{Value, json, toml};
use crate::{Failed, Result, at};

const DATABASE_URL: &str = "https://github.com/RustSec/advisory-db";
const INDEX_URL: &str = "https://index.crates.io";

/// Upstream crate, the release that the fork is based on (`DEPENDENCIES.md`), and the fork.
const FORKS: [(&str, &str, &str); 5] = [
    ("alacritty_terminal", "0.26.0", "crates/vts-alacritty"),
    ("sunset", "0.6.0", "crates/vts-sunset"),
    ("vte", "0.15.0", "crates/vts-vte"),
    ("xarxa", "0.15.0", "crates/vts-xarxa"),
    ("xarxa-driver", "0.2.0", "crates/vts-xarxa/src/driver"),
];

/// Advisories that do not concern us or are fixed in our fork: id and reason.
const IGNORE: [(&str, &str); 0] = [];

/// The database has far more; fewer means that its format or place has changed.
const MIN_ADVISORIES: usize = 1000;

/// Name and version.
type Package = (String, String);

/// Print what was found; an error if there are problems. `offline` takes the last copy of the
/// database and does not ask the index.
pub fn check(root: &Path, offline: bool) -> Result<()> {
    let read = |name: &str| {
        let path = root.join(name);
        toml(&at(&path, fs::read_to_string(&path))?).map(Value::Table)
    };
    let mut locked = BTreeMap::new();
    for package in read("Cargo.lock")?.get("package").list() {
        // Our own crates have no source.
        if package.get("source") != &Value::Null {
            let id = (
                package.need("name")?.into(),
                package.need("version")?.into(),
            );
            locked.insert(id, package.need("checksum")?.to_string());
        }
    }
    // `make vendor-check` makes sure that these are the crates we compile.
    let mut compiled: BTreeSet<Package> = BTreeSet::new();
    for audit in read("supply-chain/audits.toml")?.get("audit").list() {
        compiled.insert((audit.need("crate")?.into(), audit.need("version")?.into()));
    }
    if compiled.is_empty() || !compiled.iter().all(|package| locked.contains_key(package)) {
        return Err("audits.toml does not match Cargo.lock: run make vendor-check".into());
    }
    let forks: BTreeMap<Package, &str> = FORKS
        .iter()
        .map(|(name, version, fork)| ((name.to_string(), version.to_string()), *fork))
        .collect();

    let database = root.join("target/advisory-db");
    if !offline {
        if database.exists() {
            at(&database, fs::remove_dir_all(&database))?;
        }
        let clone = ["clone", "--quiet", "--depth", "1", DATABASE_URL].map(Path::new);
        run("git", &[&clone[..], &[&database]].concat())?;
    }
    let entries = advisories(&database)?;

    let mut problems = 0;
    let all: BTreeSet<&Package> = locked.keys().chain(forks.keys()).collect();
    for package in all {
        let (name, version) = package;
        for entry in &entries {
            let advisory = entry.get("advisory");
            if advisory.need("package")? != name || !affected(version, entry)? {
                continue;
            }
            let id = advisory.need("id")?;
            let kind = advisory.get("informational").text();
            let found = format!(
                "{name} {version}: {id} ({})",
                kind.unwrap_or("vulnerability")
            );
            let fork = forks.get(package);
            if let Some((_, reason)) = IGNORE.iter().find(|(ignored, _)| *ignored == id) {
                println!("ignored: {found}: {reason}");
            } else if fork.is_none() && !compiled.contains(package) {
                println!("stub, not compiled: {found}");
            } else {
                problems += 1;
                let place = fork.map(|fork| format!(", forked in {fork}"));
                println!("PROBLEM: {found}{}", place.unwrap_or_default());
                println!("  https://rustsec.org/advisories/{id}");
            }
        }
    }
    if !offline {
        for package in compiled.iter().chain(forks.keys()).collect::<BTreeSet<_>>() {
            let (name, version) = package;
            let url = format!("{INDEX_URL}/{}", place_in_index(name));
            let options = [
                "--fail",
                "--silent",
                "--show-error",
                "--max-time",
                "30",
                "--proto",
                "=https",
            ];
            let releases = text("curl", &[&options[..], &[url.as_str()]].concat())?;
            let checksum = locked.get(package).map(String::as_str);
            if let Some(problem) = index_problem(&releases, version, checksum)? {
                problems += 1;
                println!("PROBLEM: {name} {version} {problem}");
            }
        }
    }
    let result = format!(
        "{} advisories, {} compiled crates, {} forks, {} stubs: {} problem(s)",
        entries.len(),
        compiled.len(),
        forks.len(),
        locked.len() - compiled.len(),
        problems
    );
    if problems > 0 {
        return Err(result.into());
    }
    println!("{result}");
    Ok(())
}

/// All advisories for crates that have not been withdrawn.
fn advisories(database: &Path) -> Result<Vec<Value>> {
    let crates = database.join("crates");
    let (mut found, mut total) = (vec![], 0);
    for directory in at(&crates, fs::read_dir(&crates))? {
        let directory = directory?.path();
        if !directory.is_dir() {
            continue;
        }
        for file in at(&directory, fs::read_dir(&directory))? {
            let path = file?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !(name.starts_with("RUSTSEC-") && name.ends_with(".md")) {
                continue;
            }
            total += 1;
            let entry = advisory(&at(&path, fs::read_to_string(&path))?);
            let entry =
                entry.map_err(|Failed(why)| Failed(format!("cannot read {name}: {why}")))?;
            if entry.get("advisory").get("withdrawn") == &Value::Null {
                found.push(entry);
            }
        }
    }
    if total < MIN_ADVISORIES {
        let place = database.display();
        return Err(format!("only {total} advisories in {place}: has the format changed?").into());
    }
    // The order of a directory is not fixed.
    let id = |entry: &Value| entry.get("advisory").get("id").text().map(String::from);
    found.sort_by_key(id);
    Ok(found)
}

/// The TOML at the start of an advisory.
fn advisory(text: &str) -> Result<Value> {
    let head = text.trim_start().strip_prefix("```toml\n");
    let head = head.and_then(|rest| rest.split_once("\n```"));
    let entry = Value::Table(toml(head.ok_or("no TOML at the start")?.0)?);
    for key in ["id", "package"] {
        entry.get("advisory").need(key)?;
    }
    Ok(entry)
}

/// Whether no range of an advisory says that this version is safe.
fn affected(version: &str, entry: &Value) -> Result<bool> {
    let ranges = entry.get("versions");
    for list in [ranges.get("patched"), ranges.get("unaffected")] {
        for range in list.list() {
            if meets(version, range.text().ok_or("a range that is not text")?)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Where the index has the releases of a crate.
fn place_in_index(name: &str) -> String {
    let name = name.to_lowercase();
    match name.len() {
        1 | 2 => format!("{}/{name}", name.len()),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    }
}

/// What the index has against a version, if anything. It has a line of JSON for each release.
fn index_problem(
    releases: &str,
    version: &str,
    checksum: Option<&str>,
) -> Result<Option<&'static str>> {
    for line in releases.lines() {
        let release = json(line)?;
        if release.need("vers")? != version {
            continue;
        }
        let sum = release.need("cksum")?;
        return Ok(match release.get("yanked") {
            _ if checksum.is_some_and(|ours| ours != sum) => {
                Some("has another checksum on crates.io than in Cargo.lock")
            }
            Value::Bool(false) => None,
            Value::Bool(true) => Some("was yanked from crates.io"),
            _ => return Err("the index does not say whether it was yanked".into()),
        });
    }
    Ok(Some("is no longer in the crates.io index"))
}

/// A version as semver sorts it.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: [u64; 3],
    pre: Pre,
}

/// A release comes after its pre-releases.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Pre {
    Before(Vec<Part>),
    Release,
}

/// Numbers come before words.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

impl Version {
    /// The version, and how many of its three numbers are there; the others are 0.
    fn read(text: &str) -> Result<(Version, usize)> {
        Version::parse(text).ok_or_else(|| Failed(format!("cannot read version {text:?}")))
    }

    fn parse(text: &str) -> Option<(Version, usize)> {
        let good = |c: char| c.is_ascii_alphanumeric() || "-.".contains(c);
        let (text, build) = text.split_once('+').unwrap_or((text, "0"));
        let (release, pre) = match text.split_once('-') {
            Some((release, pre)) => (release, Some(pre)),
            None => (text, None),
        };
        if build.is_empty() || !build.chars().all(good) || !pre.unwrap_or("0").chars().all(good) {
            return None;
        }
        let number = |text: &str| {
            let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| text.parse().ok()).flatten()
        };
        let mut numbers = [0; 3];
        let mut given = 0;
        for part in release.split('.') {
            *numbers.get_mut(given)? = number(part)?;
            given += 1;
        }
        let part = |text: &str| match number(text) {
            Some(number) => Some(Part::Number(number)),
            None if text.is_empty() => None,
            None => Some(Part::Word(text.into())),
        };
        let pre = match pre {
            Some(pre) => Pre::Before(pre.split('.').map(part).collect::<Option<_>>()?),
            None => Pre::Release,
        };
        Some((Version { numbers, pre }, given))
    }
}

/// Whether a version meets a requirement such as `>= 1.2.3, < 1.3.0`.
fn meets(version: &str, requirement: &str) -> Result<bool> {
    let (ours, _) = Version::read(version)?;
    let mut all = true;
    for part in requirement.split(',') {
        let part = part.trim();
        let operator = [">=", "<=", ">", "<", "=", "^"]
            .into_iter()
            .find(|operator| part.starts_with(operator))
            .unwrap_or("");
        let (bound, given) = Version::read(part[operator.len()..].trim_start())?;
        let order = ours.cmp(&bound);
        all &= match operator {
            ">=" => order != Ordering::Less,
            "<=" => order != Ordering::Greater,
            ">" => order == Ordering::Greater,
            "<" => order == Ordering::Less,
            "=" if given == 3 => order == Ordering::Equal,
            "=" => return Err(format!("cannot read requirement {requirement:?}").into()),
            // Up to the next change of the leftmost number that is not zero.
            _ => {
                let place = bound.numbers[..given].iter().position(|n| *n > 0);
                let place = place.unwrap_or(given - 1);
                let mut end = [0; 3];
                end[..=place].copy_from_slice(&bound.numbers[..=place]);
                end[place] += 1;
                order != Ordering::Less && ours.numbers < end
            }
        };
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements() {
        for (version, requirement, expected) in [
            ("1.0.157", ">= 1.0.157", true),
            ("1.0.156", ">= 1.0.157", false),
            ("1.10.0", "> 1.9.9", true),
            ("1.9.9", "> 1.9.9", false),
            ("1.38.5", ">= 1.38.2, < 1.39.0", true),
            ("1.39.0", ">= 1.38.2, < 1.39.0", false),
            ("0.3.10", "<= 0.3.9", false),
            ("0.3.10", "= 0.3.10", true),
            ("1.0.0-rc.2", ">= 1.0.0", false),
            ("1.0.0-rc.10", "> 1.0.0-rc.2", true),
            ("1.0.0-rc", "> 1.0.0-9", true),
            ("0.2.9", "^0.2.3", true),
            ("0.3.0", "^0.2.3", false),
            ("0.0.4", "^0.0.3", false),
            ("1.9.0", "1", true),
            ("2.0.0", "1", false),
            ("0.9.0", "0", true),
            ("1.0.0", "0", false),
            ("2.0.1+wasi-0.2.12", "< 2.0.2", true),
        ] {
            assert_eq!(
                meets(version, requirement),
                Ok(expected),
                "{version} {requirement}"
            );
        }
        for bad in [
            "",
            "= 1.2",
            "~1.2",
            ">= 1.2.3.4",
            ">= x",
            "1.2.*",
            ">= 1.2.3 < 2",
            ">= 1.",
            ">= 1.0.0-",
        ] {
            assert!(meets("1.0.0", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_advisory() {
        let text = "```toml\n[advisory]\nid = \"RUSTSEC-1\"\npackage = \"a\"\n\n[versions]\npatched = [\">= 1.2.0\"]\nunaffected = [\"< 1.1.0\"]\n```\n\n# Title\n";
        let entry = advisory(text).unwrap();
        for (version, expected) in [("1.0.9", false), ("1.1.0", true), ("1.2.0", false)] {
            assert_eq!(affected(version, &entry), Ok(expected), "{version}");
        }
        assert!(advisory("# Title\n").is_err());
        assert!(advisory("```toml\n[advisory]\nid = \"RUSTSEC-1\"\n```\n").is_err());
    }

    #[test]
    fn the_index() {
        let releases = r#"{"name":"a","vers":"1.0.0","cksum":"11","yanked":true}
{"name":"a","vers":"1.0.1","cksum":"22","yanked":false}"#;
        let problem = |version, sum| index_problem(releases, version, sum).unwrap();
        assert_eq!(problem("1.0.1", Some("22")), None);
        assert_eq!(problem("1.0.1", None), None);
        assert!(problem("1.0.1", Some("23")).unwrap().contains("checksum"));
        assert!(problem("1.0.0", Some("11")).unwrap().contains("yanked"));
        assert!(problem("1.0.2", None).unwrap().contains("no longer"));
        assert!(index_problem(r#"{"vers":"1.0.0","cksum":"1"}"#, "1.0.0", None).is_err());
        assert!(index_problem("<html>", "1.0.0", None).is_err());
        for (name, place) in [
            ("a", "1/a"),
            ("cc", "2/cc"),
            ("Log", "3/l/log"),
            ("serde", "se/rd/serde"),
        ] {
            assert_eq!(place_in_index(name), place);
        }
    }
}
