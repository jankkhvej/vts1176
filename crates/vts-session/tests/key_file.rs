//! Key files, in both directions against the computer's `ssh-keygen`, and
//! damaged ones. All keys are made for the test and thrown away.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "a test may stop at any mistake"
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use vts_crypto::bcrypt::Bcrypt;
use vts_crypto::{Secret, SigningKey, ed25519_verify};
use vts_session::key_file::{self, KeyFile, Lock, Locked, Problem, ROUNDS, read};

const SEED: [u8; 32] = [0x5a; 32];
const PASSPHRASE: &str = "zażółć ґанок 7";
const CHACHA: &str = "chacha20-poly1305@openssh.com";

fn keys(passphrase: &str, salt: &[u8], rounds: u32) -> Box<Bcrypt<64>> {
    let mut work = Box::new(Bcrypt::idle());
    work.start(passphrase.as_bytes(), salt, rounds).unwrap();
    while work.step().is_none() {}
    work
}

fn locked_file(comment: &str) -> String {
    let salt = [7; 16];
    let mut work = keys(PASSPHRASE, &salt, ROUNDS);
    let lock = Lock {
        keys: work.step().unwrap(),
        salt: &salt,
    };
    let file = key_file::write(&SEED, comment, 0x0102_0304, Some(lock));
    String::from_utf8(file.to_vec()).unwrap()
}

fn open_file(comment: &str) -> String {
    let file = key_file::write(&SEED, comment, 0x0102_0304, None);
    String::from_utf8(file.to_vec()).unwrap()
}

fn locked(file: &[u8]) -> Locked {
    match read(file) {
        Ok(KeyFile::Locked(locked)) => locked,
        Ok(KeyFile::Open(_)) => panic!("not encrypted"),
        Err(e) => panic!("{e:?}"),
    }
}

fn unlock(file: &[u8], passphrase: &str) -> Result<[u8; 32], Problem> {
    let locked = locked(file);
    let (salt, rounds) = locked.salt_and_rounds();
    let mut work = keys(passphrase, salt, rounds);
    let key = locked.open(work.step().unwrap())?;
    assert_eq!(key.public(), locked.public());
    // It can sign.
    assert!(ed25519_verify(key.public(), b"text", &key.sign(b"text")));
    Ok(*key.public())
}

fn problem(file: &[u8]) -> Option<Problem> {
    read(file).err()
}

/// A directory of its own for each test, empty at the start.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("key-file-{name}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    /// As `ssh` wants it: nobody else may read it.
    fn write(&self, name: &str, text: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).unwrap();
        path
    }
}

fn keygen(args: &[&str], file: &Path) -> Result<String, String> {
    let out = Command::new("ssh-keygen")
        .args(args)
        .arg("-f")
        .arg(file)
        .output()
        .expect("ssh-keygen runs");
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    match out.status.success() {
        true => Ok(text(&out.stdout)),
        false => Err(text(&out.stderr)),
    }
}

#[test]
fn openssh_reads_our_files() {
    let folder = Folder::new("ours");
    let public = *SigningKey::from_seed(&SEED).public();
    let line = key_file::public_line(&public, "me@terminal");

    let file = folder.write("open", &open_file("me@terminal"));
    assert_eq!(keygen(&["-y", "-P", ""], &file).unwrap().trim(), line);

    let file = folder.write("locked", &locked_file("me@terminal"));
    assert_eq!(
        keygen(&["-y", "-P", PASSPHRASE], &file).unwrap().trim(),
        line
    );
    let error = keygen(&["-y", "-P", "wrong"], &file).unwrap_err();
    assert!(error.contains("incorrect passphrase"), "{error}");
}

#[test]
fn we_read_openssh_files() {
    let folder = Folder::new("theirs");
    for (name, passphrase, more) in [
        ("open", "", &[][..]),
        ("locked", PASSPHRASE, &["-Z", CHACHA]),
        ("rounds", "p", &["-Z", CHACHA, "-a", "3"]),
    ] {
        let path = folder.0.join(name);
        let args = [
            &["-q", "-t", "ed25519", "-C", "someone", "-N", passphrase],
            more,
        ]
        .concat();
        keygen(&args, &path).unwrap();
        let file = std::fs::read(&path).unwrap();
        let public = match passphrase {
            "" => match read(&file) {
                Ok(KeyFile::Open(key)) => *key.public(),
                _ => panic!("{name}"),
            },
            _ => {
                assert_eq!(unlock(&file, "wrong"), Err(Problem::WrongPassphrase));
                unlock(&file, passphrase).unwrap()
            }
        };
        let line = std::fs::read_to_string(path.with_extension("pub")).unwrap();
        assert_eq!(key_file::public_line(&public, "someone"), line.trim());
    }
}

#[test]
fn files_we_cannot_use_are_named() {
    let folder = Folder::new("others");
    let path = folder.0.join("aes");
    keygen(&["-q", "-t", "ed25519", "-N", "p"], &path).unwrap();
    let file = std::fs::read(&path).unwrap();
    assert_eq!(problem(&file), Some(Problem::OtherCipher));
    // And what we tell people to do about it helps.
    keygen(&["-q", "-p", "-P", "p", "-N", "p", "-Z", CHACHA], &path).unwrap();
    unlock(&std::fs::read(&path).unwrap(), "p").unwrap();

    let path = folder.0.join("ecdsa");
    keygen(&["-q", "-t", "ecdsa", "-N", ""], &path).unwrap();
    let file = std::fs::read(&path).unwrap();
    assert_eq!(problem(&file), Some(Problem::OtherType));

    for text in [
        "",
        "ssh-ed25519 AAAA",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
    ] {
        assert_eq!(problem(text.as_bytes()), Some(Problem::NotAKey));
    }
}

#[test]
fn other_line_ends_and_comments_do_no_harm() {
    let public = *SigningKey::from_seed(&SEED).public();
    // Comments of every length, for each amount of padding.
    for len in 0..=16 {
        let file = open_file(&"c".repeat(len));
        assert!(matches!(read(file.as_bytes()), Ok(KeyFile::Open(k)) if *k.public() == public));
    }
    let file = locked_file("me").replace('\n', "\r\n") + "\r\n\r\n";
    assert_eq!(unlock(file.as_bytes(), PASSPHRASE), Ok(public));
}

/// The bytes in a file, and a file made of bytes.
fn bytes_of(file: &str) -> Vec<u8> {
    use base64::Engine;
    let code: String = file.lines().filter(|l| !l.starts_with('-')).collect();
    base64::engine::general_purpose::STANDARD
        .decode(code)
        .unwrap()
}

fn file_of(bytes: &[u8]) -> String {
    use base64::Engine;
    let code = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{code}\n-----END OPENSSH PRIVATE KEY-----\n")
}

/// What a file says when it is read and, if need be, opened.
fn outcome(file: &str, keys: &Secret<64>) -> Result<(), Problem> {
    match read(file.as_bytes())? {
        KeyFile::Open(_) => Ok(()),
        KeyFile::Locked(locked) => locked.open(keys).map(|_| ()),
    }
}

#[test]
fn damaged_files_are_refused() {
    let mut work = keys(PASSPHRASE, &[7; 16], ROUNDS);
    let keys = work.step().unwrap();
    for (file, harmless) in [
        // The number of rounds and the salt are used before anything is
        // checked. `keys` does not come from them here, so changes of the
        // salt and of the lowest bits of the rounds go unnoticed.
        (locked_file("me"), 16 * 8 + 11),
        // In an open file only the comment can change.
        (open_file("me"), 2 * 8),
    ] {
        let good = bytes_of(&file);
        assert_eq!(outcome(&file_of(&good), keys), Ok(()));
        let mut unnoticed = 0;
        for bit in 0..good.len() * 8 {
            let mut bad = good.clone();
            bad[bit / 8] ^= 1 << (bit % 8);
            unnoticed += usize::from(outcome(&file_of(&bad), keys).is_ok());
        }
        assert!(unnoticed <= harmless, "{unnoticed} of {harmless}");
        for len in 0..good.len() {
            assert!(outcome(&file_of(&good[..len]), keys).is_err(), "{len}");
        }
        let longer = [&good[..], &[0]].concat();
        assert_eq!(outcome(&file_of(&longer), keys), Err(Problem::NotAKey));
    }
}

#[test]
fn a_public_key_that_does_not_belong_is_refused() {
    let good = bytes_of(&open_file("me"));
    let ours = *SigningKey::from_seed(&SEED).public();
    let other = *SigningKey::from_seed(&[1; 32]).public();
    let places: Vec<usize> = (0..good.len() - 32)
        .filter(|&i| good[i..i + 32] == ours)
        .collect();
    assert_eq!(places.len(), 3);
    // Any one, two or all three of them.
    for which in 1..8 {
        let mut bad = good.clone();
        for (n, &at) in places.iter().enumerate() {
            if which & (1 << n) != 0 {
                bad[at..at + 32].copy_from_slice(&other);
            }
        }
        assert_eq!(problem(file_of(&bad).as_bytes()), Some(Problem::NotAKey));
    }
}

fn string(bytes: &[u8]) -> Vec<u8> {
    [&(bytes.len() as u32).to_be_bytes()[..], bytes].concat()
}

/// A file with a passphrase in name only: its parts as given.
fn locked_with(options: &[u8], blob_end: &[u8]) -> String {
    let public = *SigningKey::from_seed(&SEED).public();
    let blob = [&string(b"ssh-ed25519")[..], &string(&public), blob_end].concat();
    file_of(
        &[
            b"openssh-key-v1\0",
            &string(CHACHA.as_bytes())[..],
            &string(b"bcrypt"),
            &string(options),
            &1u32.to_be_bytes(),
            &string(&blob),
            &string(&[0; 136]),
            &[0; 16],
        ]
        .concat(),
    )
}

#[test]
fn limits_of_the_public_fields() {
    let options =
        |salt: usize, rounds: u32| [&string(&vec![1; salt])[..], &rounds.to_be_bytes()].concat();
    for (salt, rounds) in [(16, 32), (1, 1), (16, 1024)] {
        let file = locked_with(&options(salt, rounds), b"");
        let locked = locked(file.as_bytes());
        assert_eq!(locked.salt_and_rounds(), (&vec![1; salt][..], rounds));
    }
    for (salt, rounds) in [(0, 32), (17, 32), (16, 0), (16, 1025), (16, u32::MAX)] {
        let file = locked_with(&options(salt, rounds), b"");
        assert_eq!(problem(file.as_bytes()), Some(Problem::OtherCipher));
    }
    let longer = [&options(16, 32)[..], b"x"].concat();
    for file in [
        locked_with(&longer, b""),
        locked_with(&options(16, 32), b"x"),
        locked_with(b"", b""),
    ] {
        assert_eq!(problem(file.as_bytes()), Some(Problem::NotAKey));
    }
}

#[test]
fn the_padding_has_to_be_right() {
    let good = bytes_of(&open_file(""));
    // The secret part is the last string; without a comment it has 4 + 4 +
    // 15 + 36 + 68 + 4 bytes and five of padding.
    let (before, secret) = good.split_at(good.len() - 136);
    let before = &before[..before.len() - 4];
    let with = |padding: &[u8]| {
        let secret = [&secret[..131], padding].concat();
        file_of(&[before, &string(&secret)].concat())
    };
    assert!(read(with(&[1, 2, 3, 4, 5]).as_bytes()).is_ok());
    for padding in [
        &[][..],
        &[1, 2, 3, 4],
        &[1, 2, 3, 4, 5, 6],
        &[1, 2, 3, 4, 6],
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13],
    ] {
        let file = with(padding);
        assert_eq!(
            problem(file.as_bytes()),
            Some(Problem::NotAKey),
            "{padding:?}"
        );
    }
}

#[test]
fn lines_are_as_long_as_those_of_openssh() {
    let folder = Folder::new("lines");
    let ours = open_file("me");
    let path = folder.write("key", &ours);
    // ssh-keygen writes the file anew, with other check numbers.
    keygen(&["-q", "-p", "-P", "", "-N", ""], &path).unwrap();
    let theirs = std::fs::read_to_string(&path).unwrap();
    let lengths = |file: &str| file.split('\n').map(str::len).collect::<Vec<_>>();
    assert_eq!(lengths(&ours), lengths(&theirs));
}
