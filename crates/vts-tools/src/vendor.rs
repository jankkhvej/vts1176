//! Vendor all Rust crates into `vendor/`, keeping only what our platforms use.
//!
//! `cargo vendor` copies every package in `Cargo.lock`, including dependencies that only exist
//! for platforms we never build (Windows, wasm, SDL...). Each package that no build of ours can
//! use is then replaced with a stub: its `Cargo.toml` (so Cargo can still resolve the lock file)
//! without bin, example, test and bench targets, build script or `links`, an empty
//! `src/lib.rs`, and file checksums to match. The package checksum from `Cargo.lock` is kept.
//! Stubs are never compiled.
//!
//! The kernel is built with `-Zbuild-std`, so Cargo also resolves the standard library's own
//! lock file (`library/Cargo.lock` in the pinned toolchain's rust-src). Its dependencies from
//! crates.io are vendored too (`--sync`) and become stubs like the rest: core and alloc compile
//! none of them, Cargo only needs their manifests.
//!
//! `cargo-tree.txt` has the dependency tree per platform, checked in so that every change to it
//! shows up in review. `supply-chain/audits.toml` must have an entry for every compiled crate
//! that matches its version, checksum and files, and a full review of those linked into
//! `kernel.img`. The C code and test data in `third_party/` must match the `SHA256SUMS` file in
//! each directory, with no file missing or extra.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::command::{run_in, sha256_all, text_from};
use crate::value::{Table, Value, json, toml};
use crate::{Failed, Result, at};

/// The platforms we build for: the Pi kernel and the macOS desktop harness.
const PI: &str = "armv6-none-eabihf";
const MAC: &str = "aarch64-apple-darwin";
/// The crate that becomes `kernel.img`; everything it links must be read in full.
const KERNEL: &str = "vts-kernel";
/// Ours; every other file in a directory of `third_party/` comes from upstream.
const OWN_FILES: [&str; 2] = ["README.md", "SHA256SUMS"];

/// Tables of a manifest that name files a stub does not have; Cargo checks them.
const DROP_TABLES: [&str; 5] = ["bin", "example", "test", "bench", "lib"];
/// Keys of `[package]` that would make Cargo run or link something.
const DROP_PACKAGE_KEYS: [&str; 2] = ["build", "links"];
const STUB_LIB: &str = "src/lib.rs";
const CHECKSUMS: &str = ".cargo-checksum.json";

/// Name and version.
type Package = (String, String);

/// The repository, or a part of a copy of it in a test.
pub struct Repository<'r>(pub &'r Path);

impl Repository<'_> {
    /// Vendor again (needs the network), write `cargo-tree.txt` and check everything.
    pub fn vendor(&self) -> Result<()> {
        let vendor = self.0.join("vendor");
        let sysroot = String::from_utf8(run_in(self.0, "rustc", &["--print", "sysroot"])?);
        let sysroot = sysroot.map_err(|_| "a sysroot that is not UTF-8")?;
        let library = Path::new(sysroot.trim()).join("lib/rustlib/src/rust/library/Cargo.toml");
        if vendor.exists() {
            at(&vendor, fs::remove_dir_all(&vendor))?;
        }
        // It ignores our [source] replacement, so this downloads from crates.io (the only step
        // that may use the network) and checks each package against the lock files.
        let (library, target) = (library.display().to_string(), vendor.display().to_string());
        self.cargo(&[
            "vendor",
            "--config",
            "net.offline=false",
            "--locked",
            "--versioned-dirs",
            "--sync",
            &library,
            &target,
        ])?;
        // Read after vendoring: with the source replacement in .cargo/config.toml, Cargo reads
        // the manifests from vendor/.
        let used = self.used()?;
        let (mut kept, mut stubs) = (0, vec![]);
        for path in entries(&vendor)?.iter().filter(|path| path.is_dir()) {
            let manifest = manifest(path)?;
            let package = Value::Table(toml(&manifest)?).get("package").clone();
            if used.contains(&package_of(&package)?) {
                kept += 1;
            } else {
                stub(path, &manifest)?;
                stubs.push(name_of(path));
            }
        }
        self.write_tree()?;
        println!("vendor/: {kept} packages kept, {} stubbed", stubs.len());
        stubs.iter().for_each(|name| println!("  stub: {name}"));
        println!("cargo-tree.txt: written");
        self.check_the_rest(&used)
    }

    /// Write `cargo-tree.txt`.
    pub fn write_tree(&self) -> Result<()> {
        let path = self.0.join("cargo-tree.txt");
        at(&path, fs::write(&path, self.tree()?))
    }

    /// Check `cargo-tree.txt`, `third_party/` and the audits, without the network.
    pub fn check(&self) -> Result<()> {
        let path = self.0.join("cargo-tree.txt");
        if at(&path, fs::read_to_string(&path))? != self.tree()? {
            return Err("cargo-tree.txt is out of date: run make tree".into());
        }
        self.check_the_rest(&self.used()?)
    }

    fn check_the_rest(&self, used: &BTreeSet<Package>) -> Result<()> {
        let (files, problems) = self.third_party()?;
        none("third_party/", &problems)?;
        println!("third_party/: all {files} files as upstream");
        let problems = self.audits(used, &self.linked()?)?;
        none("supply-chain/audits.toml", &problems)?;
        println!(
            "supply-chain/audits.toml: all {} compiled crates audited",
            used.len()
        );
        Ok(())
    }

    fn cargo(&self, args: &[&str]) -> Result<String> {
        let out = String::from_utf8(run_in(self.0, "cargo", args)?);
        out.map_err(|_| Failed(format!("cargo {} printed no UTF-8", args[0])))
    }

    fn metadata(&self, target: &str) -> Result<Metadata> {
        Metadata::read(&self.cargo(&[
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--all-features",
            "--filter-platform",
            target,
        ])?)
    }

    /// Every package from crates.io that some build of ours uses, with all kinds of
    /// dependencies. The kernel only builds for the Pi, so for the Mac its own dependencies (and
    /// theirs, such as rlsf's libc for unix) do not count.
    fn used(&self) -> Result<BTreeSet<Package>> {
        let mut used = self.metadata(PI)?.reachable(|_| true, true)?;
        used.extend(self.metadata(MAC)?.reachable(|name| name != KERNEL, true)?);
        Ok(used)
    }

    /// Those linked into `kernel.img`, so without build and dev dependencies.
    fn linked(&self) -> Result<BTreeSet<Package>> {
        self.metadata(PI)?.reachable(|name| name == KERNEL, false)
    }

    /// The text of `cargo-tree.txt`.
    fn tree(&self) -> Result<String> {
        let mut trees = vec![];
        for (target, skip) in [(PI, &[][..]), (MAC, &["--exclude", KERNEL])] {
            let edges = ["--target", target, "--edges", "normal,build"];
            let args = [
                &["tree", "--workspace"],
                skip,
                &["--locked", "--offline"],
                &edges,
            ];
            // Local paths stay out of the repository.
            let here = format!("({}/", self.0.display());
            let tree = self.cargo(&args.concat())?.replace(&here, "(./");
            let shown = [&["cargo", "tree", "--workspace"], skip, &edges].concat();
            trees.push(format!("# {}\n\n{tree}", shown.join(" ")));
        }
        Ok(trees.join("\n"))
    }

    /// Problems with `supply-chain/audits.toml`; none if it is complete.
    fn audits(&self, used: &BTreeSet<Package>, linked: &BTreeSet<Package>) -> Result<Vec<String>> {
        let lock = self.toml("Cargo.lock")?;
        let mut checksums = BTreeMap::new();
        for package in lock.get("package").list() {
            checksums.insert(package_of(package)?, package.get("checksum"));
        }
        let audits = self.toml("supply-chain/audits.toml")?;
        let mut problems = vec![];
        let mut entries_by_package = BTreeMap::new();
        for (number, audit) in (1..).zip(audits.get("audit").list()) {
            let (Some(name), Some(version)) =
                (audit.get("crate").text(), audit.get("version").text())
            else {
                problems.push(format!("audit entry {number}: needs crate and version"));
                continue;
            };
            let package = (name.to_string(), version.to_string());
            if entries_by_package.insert(package, audit).is_some() {
                problems.push(format!("{name} {version}: two audit entries"));
            }
        }

        let vendor = self.0.join("vendor");
        for package in used {
            let (name, version) = package;
            let mut problem = |what: &str| problems.push(format!("{name} {version}: {what}"));
            let Some(audit) = entries_by_package.get(package) else {
                problem("no audit entry");
                continue;
            };
            let checksum = audit.get("checksum");
            if checksum.text().is_none() || checksums.get(package) != Some(&checksum) {
                problem("audit checksum does not match Cargo.lock");
            }
            let found = digest(&vendor.join(format!("{name}-{version}")))?;
            if audit.get("files").text() != Some(&found) {
                problem(&format!(
                    "vendor/ is not what was audited (files = \"{found}\")"
                ));
            }
            let review = audit.get("review").text();
            if !matches!(review, Some("full" | "partial" | "none")) {
                problem("review must be full, partial or none");
            }
            if linked.contains(package) && review != Some("full") {
                problem("linked into kernel.img, needs review = \"full\"");
            }
        }
        for (name, version) in entries_by_package.keys().filter(|p| !used.contains(*p)) {
            problems.push(format!(
                "{name} {version}: audit entry for a crate that is not used"
            ));
        }
        let compiled: BTreeSet<String> = used.iter().map(|(n, v)| format!("{n}-{v}")).collect();
        for path in entries(&vendor)? {
            let name = name_of(&path);
            if !compiled.contains(&name) && !is_stub(&path)? {
                problems.push(format!("vendor/{name}: not used, but not a stub"));
            }
        }
        Ok(problems)
    }

    fn toml(&self, name: &str) -> Result<Value> {
        let path = self.0.join(name);
        let table = toml(&at(&path, fs::read_to_string(&path))?);
        let table = table.map_err(|Failed(why)| Failed(format!("{name}, {why}")))?;
        Ok(Value::Table(table))
    }

    /// Number of files in `third_party/`, and what is wrong: every upstream file has to be in
    /// `SHA256SUMS` and unchanged.
    fn third_party(&self) -> Result<(usize, Vec<String>)> {
        let (mut count, mut problems) = (0, vec![]);
        for directory in entries(&self.0.join("third_party"))? {
            if !directory.is_dir() {
                continue;
            }
            let sums = directory.join("SHA256SUMS");
            let mut listed = BTreeMap::new();
            for line in at(&sums, fs::read_to_string(&sums))?.lines() {
                let (sum, name) = line
                    .split_once("  ")
                    .ok_or_else(|| Failed(format!("{}: {line:?}", sums.display())))?;
                listed.insert(name.to_string(), sum.to_string());
            }
            let mut found = sums_of(&directory)?;
            found.retain(|(name, _)| !OWN_FILES.contains(&name.as_str()));
            count += found.len();
            let found: BTreeMap<_, _> = found.into_iter().collect();
            let names: BTreeSet<_> = listed.keys().chain(found.keys()).collect();
            for name in names {
                let what = match (listed.get(name), found.get(name)) {
                    (_, None) => "missing",
                    (None, _) => "not in SHA256SUMS",
                    (listed, found) if listed != found => "changed",
                    _ => continue,
                };
                problems.push(format!("{}/{name}: {what}", name_of(&directory)));
            }
        }
        Ok((count, problems))
    }
}

/// An error with all the problems, if there are any.
fn none(of: &str, problems: &[String]) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    let list = problems.join("\n  ");
    Err(format!("{of}: {} problem(s)\n  {list}", problems.len()).into())
}

/// What `cargo metadata` says about a platform.
struct Metadata {
    /// By their ids: name, version, and whether they come from crates.io.
    packages: BTreeMap<String, (Package, bool)>,
    members: Vec<String>,
    /// Ids of the packages that one needs, and whether as a normal dependency.
    needs: BTreeMap<String, Vec<(String, bool)>>,
}

impl Metadata {
    fn read(text: &str) -> Result<Metadata> {
        let all = json(text)?;
        let mut packages = BTreeMap::new();
        for package in all.get("packages").list() {
            let outside = package.get("source") != &Value::Null;
            packages.insert(package.need("id")?.into(), (package_of(package)?, outside));
        }
        let member = |id: &Value| id.text().map(String::from).ok_or("a member without id");
        let members = all.get("workspace_members").list();
        let members = members
            .iter()
            .map(member)
            .collect::<std::result::Result<_, _>>()?;
        let mut needs = BTreeMap::new();
        for node in all.get("resolve").get("nodes").list() {
            let mut list = vec![];
            for dep in node.get("deps").list() {
                let kinds = dep.get("dep_kinds").list();
                let normal = kinds.iter().any(|kind| kind.get("kind") == &Value::Null);
                list.push((dep.need("pkg")?.to_string(), normal));
            }
            needs.insert(node.need("id")?.into(), list);
        }
        Ok(Metadata {
            packages,
            members,
            needs,
        })
    }

    /// Packages from crates.io that these members of the workspace need, also through others:
    /// all, or only the normal dependencies.
    fn reachable(&self, member: impl Fn(&str) -> bool, all: bool) -> Result<BTreeSet<Package>> {
        let package = |id: &String| {
            let package = self.packages.get(id);
            package.ok_or_else(|| Failed(format!("cargo metadata does not describe {id}")))
        };
        let mut todo = vec![];
        for id in &self.members {
            if member(&package(id)?.0.0) {
                todo.push(id);
            }
        }
        if todo.is_empty() {
            return Err("no such member of the workspace".into());
        }
        let mut seen: BTreeSet<&String> = todo.iter().copied().collect();
        while let Some(id) = todo.pop() {
            let needs = self.needs.get(id);
            let needs = needs.ok_or_else(|| Failed(format!("no dependencies known of {id}")))?;
            for (id, normal) in needs {
                if (all || *normal) && seen.insert(id) {
                    todo.push(id);
                }
            }
        }
        let mut found = BTreeSet::new();
        for id in seen {
            let (package, outside) = package(id)?;
            if *outside {
                found.insert(package.clone());
            }
        }
        Ok(found)
    }
}

fn package_of(value: &Value) -> Result<Package> {
    Ok((value.need("name")?.into(), value.need("version")?.into()))
}

/// What is in a directory, sorted.
fn entries(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    for entry in at(directory, fs::read_dir(directory))? {
        paths.push(at(directory, entry)?.path());
    }
    paths.sort();
    Ok(paths)
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// All files below a directory, sorted. Links could lead anywhere, so they are errors.
fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut all = vec![];
    for path in entries(directory)? {
        let kind = at(&path, fs::symlink_metadata(&path))?;
        if kind.is_dir() {
            all.extend(files(&path)?);
        } else if kind.is_file() {
            all.push(path);
        } else {
            return Err(format!("{}: neither a file nor a directory", path.display()).into());
        }
    }
    Ok(all)
}

/// The names of all files below a directory and their SHA-256 sums.
fn sums_of(directory: &Path) -> Result<Vec<(String, String)>> {
    let files = files(directory)?;
    let sums = sha256_all(&files)?;
    let mut named = vec![];
    for (file, sum) in files.iter().zip(sums) {
        let name = file.strip_prefix(directory).ok().and_then(Path::to_str);
        let name = name.ok_or_else(|| Failed(format!("{}: not UTF-8", file.display())))?;
        named.push((name.into(), sum));
    }
    Ok(named)
}

/// One sum over names and contents of all files of a vendored package. Cargo compares them only
/// with `.cargo-checksum.json`, which lies next to them, so a change to both would go unnoticed.
fn digest(package: &Path) -> Result<String> {
    let mut list = String::new();
    for (name, sum) in sums_of(package)? {
        if name != CHECKSUMS {
            list += &format!("{sum}  {name}\n");
        }
    }
    sum_of(list.as_bytes())
}

fn sum_of(data: &[u8]) -> Result<String> {
    let said = text_from(data, "shasum", &["-a", "256"])?;
    Ok(said.split(' ').next().unwrap_or("").into())
}

fn is_stub(path: &Path) -> Result<bool> {
    let wanted = [CHECKSUMS, "Cargo.toml", STUB_LIB].map(|name| path.join(name));
    Ok(path.is_dir() && files(path)? == wanted && fs::read(path.join(STUB_LIB))?.is_empty())
}

fn manifest(package: &Path) -> Result<String> {
    let path = package.join("Cargo.toml");
    at(&path, fs::read_to_string(&path))
}

/// Replace a vendored package with a stub.
fn stub(path: &Path, manifest: &str) -> Result<()> {
    let manifest = stub_manifest(manifest)?;
    let sums = json(&fs::read_to_string(path.join(CHECKSUMS))?)?;
    sums.need("package")?;
    let Value::Table(mut sums) = sums else {
        return Err("checksums that are no table".into());
    };
    let sum = |data| sum_of(data).map(Value::Text);
    let files = Table::from([
        ("Cargo.toml".into(), sum(manifest.as_bytes())?),
        (STUB_LIB.into(), sum(b"")?),
    ]);
    sums.insert("files".into(), Value::Table(files));
    at(path, fs::remove_dir_all(path))?;
    at(path, fs::create_dir_all(path.join("src")))?;
    fs::write(path.join("Cargo.toml"), manifest)?;
    fs::write(path.join(STUB_LIB), "")?;
    fs::write(path.join(CHECKSUMS), Value::Table(sums).to_json())?;
    Ok(())
}

/// A manifest without the tables and keys that a stub cannot satisfy.
fn stub_manifest(text: &str) -> Result<String> {
    let mut out = String::new();
    let mut table = String::new();
    for line in text.lines() {
        let header = header(line);
        if let Some(name) = header {
            table = name.into();
        }
        let key = line.split('=').next().unwrap_or("").trim();
        let dropped = header.is_none() && table == "package" && DROP_PACKAGE_KEYS.contains(&key);
        if !dropped && !DROP_TABLES.contains(&table.as_str()) {
            out += line;
            out.push('\n');
        }
    }
    out += &format!("\n[lib]\npath = \"{STUB_LIB}\"\n");

    // The filter of lines is simple; prove that it did exactly what was meant.
    let mut wanted = toml(text)?;
    wanted.retain(|name, _| !DROP_TABLES.contains(&name.as_str()));
    if let Some(Value::Table(package)) = wanted.get_mut("package") {
        package.retain(|key, _| !DROP_PACKAGE_KEYS.contains(&key.as_str()));
    }
    let lib = Table::from([("path".into(), Value::Text(STUB_LIB.into()))]);
    wanted.insert("lib".into(), Value::Table(lib));
    if toml(&out)? != wanted {
        return Err("a stub's manifest differs from the intended edit".into());
    }
    Ok(out)
}

/// The first part of the name in the header of a table: `target` in `[target.x.dependencies]`.
fn header(line: &str) -> Option<&str> {
    let name = line.strip_prefix('[')?;
    let name = name.strip_prefix('[').unwrap_or(name).trim_start();
    name.split(['.', ']', ' ']).next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::TempDir;

    fn package(name: &str) -> Package {
        (name.into(), "1.0.0".into())
    }

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    const MANIFEST: &str = r#"# By Cargo.
[package]
name = "b"
version = "1.0.0"
build = "build.rs"
links = "b"
build-hint = "stays"

[lib]
name = "b"
path = "src/b.rs"

[[bin]]
name = "tool"
path = "src/tool.rs"

[features]
default = []

[target."cfg(windows)".dependencies.c]
version = "1"
"#;

    #[test]
    fn manifest_of_a_stub() {
        let made = stub_manifest(MANIFEST).unwrap();
        let wanted = r#"# By Cargo.
[package]
name = "b"
version = "1.0.0"
build-hint = "stays"

[features]
default = []

[target."cfg(windows)".dependencies.c]
version = "1"

[lib]
path = "src/lib.rs"
"#;
        assert_eq!(made, wanted);
        // The filter of lines does not know these, but the proof does.
        for text in [
            "[package]\nbuild = \"\"\"\nx\"\"\"\n",
            "package.build = \"build.rs\"\n",
            "[package]\n\"links\" = \"b\"\n",
            " [lib]\nname = \"b\"\n",
        ] {
            assert!(stub_manifest(text).is_err(), "{text}");
        }
    }

    /// `a` is compiled and linked, `b` a stub.
    fn repository() -> TempDir {
        let dir = TempDir::new().unwrap();
        write(
            dir.path(),
            &[
                ("vendor/a-1.0.0/Cargo.toml", "[package]\n"),
                ("vendor/a-1.0.0/src/lib.rs", "pub fn a() {}\n"),
                ("vendor/a-1.0.0/.cargo-checksum.json", "{}"),
                ("vendor/b-1.0.0/Cargo.toml", MANIFEST),
                ("vendor/b-1.0.0/build.rs", "fn main() {}\n"),
                (
                    "vendor/b-1.0.0/.cargo-checksum.json",
                    r#"{"files":{"build.rs":"1"},"package":"bb"}"#,
                ),
                (
                    "Cargo.lock",
                    "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nchecksum = \"aa\"\n",
                ),
                ("third_party/c/README.md", "ours"),
                ("third_party/c/x/y.c", "int y;\n"),
            ],
        );
        stub(&dir.join("vendor/b-1.0.0"), MANIFEST).unwrap();
        let sum = sum_of(b"int y;\n").unwrap();
        write(
            dir.path(),
            &[("third_party/c/SHA256SUMS", &format!("{sum}  x/y.c\n"))],
        );
        audit(dir.path(), "a", "aa", None, "full");
        dir
    }

    fn audit(root: &Path, name: &str, checksum: &str, files: Option<&str>, review: &str) {
        let found = digest(&root.join("vendor/a-1.0.0")).unwrap();
        let files = files.unwrap_or(&found);
        let entry = format!(
            "[[audit]]\ncrate = \"{name}\"\nversion = \"1.0.0\"\nchecksum = \"{checksum}\"\nfiles = \"{files}\"\nreview = \"{review}\"\n"
        );
        write(root, &[("supply-chain/audits.toml", &entry)]);
    }

    fn problems(root: &Path) -> Vec<String> {
        let a = BTreeSet::from([package("a")]);
        Repository(root).audits(&a, &a).unwrap()
    }

    #[test]
    fn audits() {
        let dir = repository();
        let root = dir.path();
        assert_eq!(problems(root), [""; 0]);
        let first = |wanted: &str| {
            let found = problems(root);
            assert!(
                found.len() == 1 && found[0].contains(wanted),
                "{wanted}: {found:?}"
            );
        };
        audit(root, "a", "ab", None, "full");
        first("does not match Cargo.lock");
        audit(root, "a", "aa", Some("00"), "full");
        first("not what was audited");
        audit(root, "a", "aa", None, "partial");
        first("linked into kernel.img");
        audit(root, "b", "aa", None, "full");
        let found = problems(root);
        assert_eq!(
            found,
            [
                "a 1.0.0: no audit entry",
                "b 1.0.0: audit entry for a crate that is not used"
            ]
        );

        // Files that were changed, added or renamed, also hidden ones.
        audit(root, "a", "aa", None, "full");
        for (name, text) in [("src/lib.rs", "pub fn b() {}\n"), ("src/.new", "")] {
            let dir = repository();
            write(&dir.join("vendor/a-1.0.0"), &[(name, text)]);
            assert!(
                problems(dir.path())[0].contains("not what was audited"),
                "{name}"
            );
        }
        write(&root.join("vendor/b-1.0.0"), &[("src/lib.rs", "x")]);
        first("not used, but not a stub");
        write(
            &root.join("vendor/b-1.0.0"),
            &[("src/lib.rs", ""), ("build.rs", "")],
        );
        first("not used, but not a stub");
    }

    #[test]
    fn a_stub() {
        let dir = repository();
        let stub = dir.join("vendor/b-1.0.0");
        assert_eq!(is_stub(&stub), Ok(true));
        let sums = json(&fs::read_to_string(stub.join(CHECKSUMS)).unwrap()).unwrap();
        assert_eq!(sums.need("package"), Ok("bb"));
        let manifest = fs::read(stub.join("Cargo.toml")).unwrap();
        let files = sums.get("files");
        assert_eq!(
            files.need("Cargo.toml"),
            Ok(sum_of(&manifest).unwrap().as_str())
        );
        assert_eq!(files.need(STUB_LIB), Ok(sum_of(b"").unwrap().as_str()));
    }

    #[test]
    fn third_party() {
        let dir = repository();
        let check = || Repository(dir.path()).third_party().unwrap();
        assert_eq!(check(), (1, vec![]));
        write(dir.path(), &[("third_party/c/x/y.c", "int z;\n")]);
        assert_eq!(check().1, ["c/x/y.c: changed"]);
        fs::rename(
            dir.join("third_party/c/x/y.c"),
            dir.join("third_party/c/x/z.c"),
        )
        .unwrap();
        assert_eq!(
            check().1,
            ["c/x/y.c: missing", "c/x/z.c: not in SHA256SUMS"]
        );
    }

    #[test]
    fn links_are_errors() {
        let dir = repository();
        std::os::unix::fs::symlink("/", dir.join("vendor/a-1.0.0/link")).unwrap();
        assert!(digest(&dir.join("vendor/a-1.0.0")).is_err());
    }

    #[test]
    fn what_is_needed() {
        let text = r#"{"packages":[
{"id":"k","name":"vts-kernel","version":"0.1.0","source":null},
{"id":"d","name":"vts-desktop","version":"0.1.0","source":null},
{"id":"1","name":"linked","version":"1.0.0","source":"registry"},
{"id":"2","name":"below","version":"1.0.0","source":"registry"},
{"id":"3","name":"build","version":"1.0.0","source":"registry"},
{"id":"4","name":"window","version":"1.0.0","source":"registry"},
{"id":"5","name":"nobody","version":"1.0.0","source":"registry"}],
"workspace_members":["k","d"],
"resolve":{"nodes":[
{"id":"k","deps":[{"pkg":"1","dep_kinds":[{"kind":null}]},{"pkg":"3","dep_kinds":[{"kind":"build"}]}]},
{"id":"d","deps":[{"pkg":"4","dep_kinds":[{"kind":"dev"},{"kind":null}]}]},
{"id":"1","deps":[{"pkg":"2","dep_kinds":[{"kind":null}]}]},
{"id":"2","deps":[]},{"id":"3","deps":[]},{"id":"4","deps":[]},{"id":"5","deps":[]}]}}"#;
        let metadata = Metadata::read(text).unwrap();
        let names = |found: Result<BTreeSet<Package>>| -> Vec<String> {
            found.unwrap().into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(
            names(metadata.reachable(|_| true, true)),
            ["below", "build", "linked", "window"]
        );
        assert_eq!(names(metadata.reachable(|n| n != KERNEL, true)), ["window"]);
        assert_eq!(
            names(metadata.reachable(|n| n == KERNEL, false)),
            ["below", "linked"]
        );
        assert!(metadata.reachable(|n| n == "other", true).is_err());
    }
}
