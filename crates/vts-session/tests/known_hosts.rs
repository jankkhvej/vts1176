//! `known_hosts` files, damaged and made up at random: no panic, a key is known only if a line
//! says so, damage to a line does nothing to the others, and adding and forgetting a host
//! leaves all other lines as they are. The answers are compared with a second reader, written
//! as plainly as possible.

use vts_session::known_hosts::{Found, add, forget, look_up};

/// xorshift64*.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, end: usize) -> usize {
        ((self.next() >> 32) as usize) % end
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.below(list.len())]
    }
}

/// Keys as numbers, and as the file has them.
const KEYS: [u8; 3] = [0, 1, 0xff];

fn key(number: u8) -> [u8; 32] {
    [number; 32]
}

fn written(number: u8) -> String {
    let mut file = vec![];
    assert!(add(&mut file, "h", &key(number)));
    let line = String::from_utf8(file).expect("text");
    line.trim_end().rsplit(' ').next().expect("a key").into()
}

const NAMES: [&str; 6] = ["pi", "pi.lan", "a", "[pi]:2222", "192.168.1.5", "aab"];

fn line(r: &mut Random) -> Vec<u8> {
    let mut l = vec![];
    if r.one_in(3) {
        l.extend(
            r.of(&["@revoked ", "@cert-authority ", "@", "@revoked\t"])
                .bytes(),
        );
    }
    if r.one_in(8) {
        l.push(b'#');
    }
    for i in 0..=r.below(3) {
        if i > 0 {
            l.push(b',');
        }
        let mut name = r.of(&NAMES).as_bytes().to_vec();
        for _ in 0..r.of(&[0, 0, 0, 1, 2, 6]) {
            let at = r.below(name.len() + 1);
            if r.one_in(2) {
                name.insert(at, r.of(b"**?a"));
            } else if at < name.len() {
                name[at] = r.of(b"*?A!");
            }
        }
        if r.one_in(6) {
            name.insert(0, b'!');
        }
        l.extend(name);
    }
    let kind = r.of(&[
        " ssh-ed25519 ",
        " ssh-ed25519 ",
        " ssh-rsa ",
        "\tssh-ed25519  ",
    ]);
    l.extend(kind.bytes());
    l.extend(written(r.of(&KEYS)).bytes());
    l.extend(r.of(&["", "", " a comment", "\r", " # x"]).bytes());
    l
}

fn damage(r: &mut Random, line: &mut Vec<u8>) {
    match r.below(4) {
        0 => line.truncate(r.below(line.len() + 1)),
        1 if !line.is_empty() => {
            line.remove(r.below(line.len()));
        }
        2 => line.insert(r.below(line.len() + 1), r.next() as u8),
        _ if !line.is_empty() => {
            let at = r.below(line.len());
            line[at] ^= 1 << r.below(8);
        }
        _ => {}
    }
}

// The second reader.

fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern, name) {
        ([], _) => name.is_empty(),
        ([b'*', p @ ..], _) => (0..=name.len()).any(|skip| matches(p, &name[skip..])),
        ([b'?', p @ ..], [_, n @ ..]) => matches(p, n),
        ([c, p @ ..], [d, n @ ..]) => c.eq_ignore_ascii_case(d) && matches(p, n),
        (_, []) => false,
    }
}

/// Marker and key of a line about this host.
fn read<'a>(line: &'a [u8], name: &str) -> Option<(Option<&'a [u8]>, &'a [u8])> {
    let mut fields: Vec<_> = line.split(u8::is_ascii_whitespace).collect();
    fields.retain(|f| !f.is_empty());
    let marker = match fields.first() {
        Some(f) if f.starts_with(b"@") => Some(fields.remove(0)),
        _ => None,
    };
    let [names, b"ssh-ed25519", key, ..] = fields[..] else {
        return None;
    };
    let names: Vec<_> = names.split(|b| *b == b',').collect();
    let hit = |p: &[u8]| matches(p, name.as_bytes());
    let not = names.iter().any(|p| p.starts_with(b"!") && hit(&p[1..]));
    let yes = names.iter().any(|p| !p.starts_with(b"!") && hit(p));
    (yes && !not && !names[0].starts_with(b"#")).then_some((marker, key))
}

fn expected(file: &[u8], name: &str, key: &str) -> Found {
    let all: Vec<_> = (1..)
        .zip(file.split(|b| *b == b'\n'))
        .filter_map(|(number, line)| read(line, name).map(|(m, k)| (number, m, k)))
        .collect();
    let is = |k: &[u8]| k == key.as_bytes();
    if let Some(l) = all.iter().find(|l| l.1 == Some(b"@revoked") && is(l.2)) {
        Found::Revoked(l.0)
    } else if all.iter().any(|l| l.1.is_none() && is(l.2)) {
        Found::Known
    } else if let Some(l) = all.iter().find(|l| l.1.is_none()) {
        Found::Other(l.0)
    } else {
        Found::Nothing
    }
}

fn lines(file: &[u8]) -> Vec<&[u8]> {
    file.split_inclusive(|b| *b == b'\n').collect()
}

#[test]
fn damaged_files() {
    let mut r = Random(0x5eed);
    let texts = KEYS.map(written);
    let (mut answers, mut damaged) = ([0; 4], 0);
    for _ in 0..30_000 {
        let mut file = vec![];
        for _ in 0..r.below(6) {
            let mut l = line(&mut r);
            for _ in 0..r.of(&[0, 0, 0, 1, 2, 10]) {
                damage(&mut r, &mut l);
                damaged += 1;
            }
            file.extend(l);
            file.extend(r.of(&["\n", "\n", "\n", "\r\n", "\n\n", ""]).bytes());
        }
        let name = r.of(&NAMES);
        for (number, text) in KEYS.iter().zip(&texts) {
            let found = look_up(&file, name, &key(*number));
            let shown = || String::from_utf8_lossy(&file).into_owned();
            assert_eq!(found, expected(&file, name, text), "{name}\n{}", shown());
            answers[match found {
                Found::Nothing => 0,
                Found::Known => 1,
                Found::Other(_) => 2,
                Found::Revoked(_) => 3,
            }] += 1;
        }

        // Adding a line changes no other one, and says what it should.
        let number = r.of(&KEYS);
        let before = look_up(&file, name, &key(number));
        let mut more = file.clone();
        assert!(add(&mut more, name, &key(number)));
        assert!(more.starts_with(&file));
        let after = look_up(&more, name, &key(number));
        match before {
            Found::Revoked(_) => assert_eq!(after, before),
            _ => assert_eq!(after, Found::Known),
        }

        // After forgetting, no key of the host is left, and all the other lines are.
        let mut less = file.clone();
        let changed = forget(&mut less, name);
        assert_eq!(changed, less != file);
        for number in KEYS {
            let found = look_up(&less, name, &key(number));
            assert!(matches!(found, Found::Nothing | Found::Revoked(_)));
        }
        let mut kept = lines(&file);
        kept.retain(|l| read(l, name).is_none_or(|(marker, _)| marker.is_some()));
        assert_eq!(lines(&less), kept);
    }
    // Each answer came often enough to say something.
    assert!(answers.iter().all(|n| *n > 500), "{answers:?}");
    assert!(damaged > 10_000);
}

#[test]
fn many_stars_take_no_time() {
    // Trying out all ways to share the name among the stars would take for ever.
    let name = "a".repeat(250);
    let file = format!("{}b ssh-ed25519 {}\n", "*a".repeat(120), written(1));
    let start = std::time::Instant::now();
    assert_eq!(look_up(file.as_bytes(), &name, &key(1)), Found::Nothing);
    assert!(start.elapsed().as_secs() < 1);
}
