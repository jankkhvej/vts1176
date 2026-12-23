//! Broken and hostile servers: random changes to whole connections.
//!
//! The client may end the connection, but must not panic, must not go on after
//! an error, must not believe an unproven host key and must not run forever.
//! Each scenario follows from its number. `VTS_SCENARIOS=100000 cargo test
//! --release` runs more of them, `VTS_FIRST=n` starts at another one.

mod common;

use common::*;
use sunset::packets::*;
use sunset::sshwire::BinString;
use sunset::{Error, Event};

/// xorshift64*: enough for tests.
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

/// Damage a payload like someone who knows the format.
fn damage(rng: &mut Rng, p: &mut Vec<u8>) {
    match rng.below(8) {
        0 => {
            let at = rng.below(p.len());
            p[at] ^= 1 << rng.below(8);
        }
        1 => {
            let at = rng.below(p.len());
            p[at] = rng.next() as u8;
        }
        2 => p.truncate(rng.below(p.len()).max(1)),
        3 => p.extend((0..rng.below(40)).map(|i| i as u8)),
        // Lengths and numbers: small, huge, and nearly right.
        4 | 5 if p.len() >= 5 => {
            let at = 1 + rng.below(p.len() - 4);
            let old = u32::from_be_bytes(p[at..at + 4].try_into().unwrap());
            let choices = [
                0,
                1,
                u32::MAX,
                1 << 31,
                35_000,
                old ^ 1,
                old.wrapping_add(1),
            ];
            let new = choices[rng.below(choices.len())];
            p[at..at + 4].copy_from_slice(&new.to_be_bytes());
        }
        // Another kind of packet with the same contents.
        6 => p[0] = [1, 2, 3, 4, 6, 7, 20, 21, 31, 51, 52, 53, 60, 80, 90, 93, 98][rng.below(17)],
        _ => {
            let at = rng.below(p.len());
            p.remove(at);
            if p.is_empty() {
                p.push(0);
            }
        }
    }
}

/// A packet that fits the format, whether it fits the moment or not.
fn made_up(rng: &mut Rng, server: &mut Server) {
    let num = [0, 0, 0, 1, u32::MAX][rng.below(5)];
    let n = [0, 1, 70_000, u32::MAX][rng.below(4)];
    match rng.below(16) {
        0 => server.send(ChannelEof { num }),
        1 => server.send(ChannelClose { num }),
        2 => server.send(ChannelWindowAdjust { num, adjust: n }),
        3 => server.send(ChannelSuccess { num }),
        4 => server.send(ChannelFailure { num }),
        5 => server.send(ChannelOpenConfirmation {
            num,
            sender_num: n,
            initial_window: n,
            max_packet: n,
        }),
        6 => server.send(UserauthSuccess {}),
        7 => server.send(NewKeys {}),
        8 => server.start_kex(),
        9 => server.send(ChannelData {
            num,
            data: BinString(&vec![7; rng.below(34_000)]),
        }),
        10 => server.send(ChannelDataExt {
            num,
            code: n,
            data: BinString(b"error"),
        }),
        11 => server.send(GlobalRequest {
            name: "x",
            want_reply: true,
            details: Rest(b"abc"),
        }),
        12 => server.send(ChannelRequest {
            num,
            want_reply: true,
            req: ChannelReqType::ExitStatus(ExitStatus { status: n }),
        }),
        13 => server.send(Ignore {
            data: BinString(&[0; 100]),
        }),
        14 => server.send(RequestSuccess { details: Rest(b"") }),
        _ => {
            let len = 1 + rng.below(50);
            let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            server.send_raw(&bytes);
        }
    }
}

/// How far the scenarios got, to see that they test something.
#[derive(Debug, Default)]
struct Seen {
    failed_in_kex: usize,
    failed_later: usize,
    logged_in: usize,
    sessions: usize,
    survived: usize,
    rekeyed: usize,
}

fn scenario(number: u64, seen: &mut Seen) {
    let mut rng = Rng::new(number);
    let (mut client, mut server) = (Client::new(), Server::new());
    let host_key = *server.host.public();

    // In some scenarios only the later part is attacked, or nothing in the
    // server's own packets.
    let rarely = [3, 10, 40, usize::MAX][rng.below(4)];
    let mut spare = [0, 3, 12][rng.below(3)];
    let mut changes = rng.clone();
    server.tamper = Box::new(move |mut p| {
        if spare > 0 {
            spare -= 1;
        } else if changes.one_in(rarely) {
            match changes.below(6) {
                0 => return vec![],
                1 => return vec![p.clone(), p],
                _ => damage(&mut changes, &mut p),
            }
        }
        vec![p]
    });
    server.start();

    let mut error = None;
    for _ in 0..rng.below(400) + 50 {
        // The server's state may not fit any more: it is only a source of
        // packets here, so what it cannot read is dropped.
        let n = rng.below(3000);
        let output = client.runner.output();
        let n = n.min(output.len());
        let sent = output[..n].to_vec();
        client.runner.consume_output(n);
        let server_alive = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            server.input(&sent);
            server.window = usize::MAX / 2;
            if rng.one_in(12) && server.got.len() > spare {
                made_up(&mut rng, &mut server);
            }
        }));
        if server_alive.is_err() {
            break;
        }
        if rng.one_in(300) && !server.out.is_empty() {
            let at = rng.below(server.out.len());
            server.out[at] ^= 1 << rng.below(8);
        }
        let n = rng.below(5000).min(server.out.len());
        client.read = !rng.one_in(4);
        let result = client.runner.input(&server.out[..n]).and_then(|taken| {
            server.out.drain(..taken);
            client.step().map(|_| ())
        });
        if let Err(e) = result
            && !matches!(e, Error::BadUsage(_) | Error::NoRoom)
        {
            error = Some(e);
            break;
        }
        if rng.one_in(10) {
            let _ = client.runner.send_data(&vec![b'k'; rng.below(2000)]);
        }
        if rng.one_in(50) {
            let _ = client.runner.window_change(80, 24);
        }
        if rng.one_in(200) {
            let _ = client.runner.close_session();
        }
    }
    // No other key was ever shown, so none was believed.
    assert!(client.host_key.is_none_or(|key| key == host_key));
    let happened = |what: &str| client.events.iter().any(|e| e == what);
    if happened("Username") {
        assert!(server.kexes > 0);
    }
    if let Some(e) = error {
        assert_eq!(client.runner.progress(), Err(e));
        assert_eq!(client.runner.input(b"x"), Err(e));
        assert!(client.runner.send_data(b"x").is_err());
        // There can be a last message.
        let _ = client.runner.disconnect(2, "bye");
        if happened("Username") {
            seen.failed_later += 1;
        } else {
            seen.failed_in_kex += 1;
        }
    } else {
        // It comes to rest without new input.
        client.read = true;
        let mut calls = 0;
        while let Ok(event) = client.runner.progress() {
            if event == Event::None && client.runner.data().is_empty() {
                break;
            }
            client.runner.consume_data(usize::MAX);
            client.runner.consume_output(usize::MAX);
            calls += 1;
            assert!(calls < 100, "never ends");
        }
        seen.survived += 1;
    }
    seen.logged_in += usize::from(happened("Authenticated"));
    seen.sessions += usize::from(!client.screen.is_empty());
    seen.rekeyed += usize::from(server.kexes > 1);
}

fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |n| n.parse().expect(name))
}

#[test]
fn hostile_servers() {
    let first = number("VTS_FIRST", 0);
    let count = number("VTS_SCENARIOS", 1500);
    let mut seen = Seen::default();
    for n in first..first + count {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scenario(n, &mut seen);
        }));
        assert!(result.is_ok(), "scenario {n}");
    }
    println!("{seen:?}");
    let enough = count as usize / 100;
    assert!(seen.failed_in_kex > enough, "{seen:?}");
    assert!(seen.failed_later > enough, "{seen:?}");
    assert!(seen.logged_in > enough, "{seen:?}");
    assert!(seen.sessions > enough, "{seen:?}");
    assert!(seen.survived > enough, "{seen:?}");
    assert!(seen.rekeyed > enough, "{seen:?}");
}

/// Bytes that are no SSH at all, or a good start and then noise.
#[test]
fn noise() {
    for seed in 0..500 {
        let mut rng = Rng::new(seed);
        let mut client = Client::new();
        let mut bytes = match seed % 3 {
            0 => vec![],
            1 => b"SSH-2.0-x\r\n".to_vec(),
            _ => b"SSH-2.0-x\r\n\0\0\x01\0".to_vec(),
        };
        bytes.extend((0..60_000).map(|_| rng.next() as u8));
        let mut at = 0;
        let ended = loop {
            match client.runner.input(&bytes[at..]) {
                Ok(n) => at += n,
                Err(_) => break true,
            }
            if client.step().is_err() {
                break true;
            }
            if at == bytes.len() {
                break false;
            }
        };
        assert!(ended && client.host_key.is_none());
    }
}
