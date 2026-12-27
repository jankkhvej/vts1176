//! Whole connections with the server in `common`.

#![expect(
    clippy::disallowed_methods,
    reason = "a seed makes the test repeatable"
)]

mod common;

use std::sync::Arc;

use common::*;
use sunset::packets::*;
use sunset::sshwire::{BinString, encode};
use sunset::{Error, MAX_PACKET, NameList, Runner, WINDOW};
use vts_crypto::SigningKey;

/// Connect to a server that sends `change(payload)` instead of each payload.
fn connect(change: impl FnMut(Vec<u8>) -> Vec<Vec<u8>> + 'static) -> (Client, Result<(), Error>) {
    let (mut client, mut server) = (Client::new(), Server::new());
    server.tamper = Box::new(change);
    server.start();
    let result = run(&mut client, &mut server, usize::MAX);
    (client, result)
}

/// Replace bytes in the server's KEXINIT.
fn in_kexinit(from: &'static str, to: &'static str) -> Result<(), Error> {
    assert_eq!(from.len(), to.len());
    let (_, result) = connect(move |mut p| {
        if p[0] == KEXINIT {
            let at = p.windows(from.len()).position(|w| w == from.as_bytes());
            p[at.unwrap()..][..to.len()].copy_from_slice(to.as_bytes());
        }
        vec![p]
    });
    result
}

#[test]
fn login_with_a_password() {
    for chunk in [1, 7, 1000, usize::MAX] {
        let (mut client, mut server) = (Client::new(), Server::new());
        server.start();
        run(&mut client, &mut server, chunk).unwrap();
        assert_eq!(
            client.events,
            [
                "Calculated",
                "Calculated",
                "HostKey",
                "Username",
                "Key",
                "Password",
                "Authenticated",
                "SessionOpened"
            ]
        );
        assert_eq!(client.host_key, Some(*server.host.public()));
        assert_eq!(client.screen, b"$ ");
        assert_eq!(client.runner.send_data(b"ls\r"), Ok(3));
        run(&mut client, &mut server, chunk).unwrap();
        assert_eq!(server.typed, b"ls\r");
        assert_eq!(client.screen, b"$ ls\r");
    }
}

#[test]
fn login_with_a_key() {
    let key = SigningKey::from_seed(&[5; 32]);
    let (mut client, mut server) = (Client::new(), Server::new());
    server.login_key = Some(*key.public());
    client.key = Some(Arc::new(key));
    server.start();
    run(&mut client, &mut server, usize::MAX).unwrap();
    // The signature is a step of its own.
    assert_eq!(
        client.events[3..],
        [
            "Username",
            "Key",
            "Calculated",
            "Authenticated",
            "SessionOpened"
        ]
    );
}

#[test]
fn a_refused_key_and_a_wrong_password() {
    let (mut client, mut server) = (Client::new(), Server::new());
    client.key = Some(Arc::new(SigningKey::from_seed(&[6; 32])));
    client.passwords = vec!["right", "wrong"];
    server.start();
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(
        client.events[3..],
        [
            "Username",
            "Key",
            "Key",
            "Password",
            "Password",
            "Authenticated",
            "SessionOpened"
        ]
    );
}

#[test]
fn nothing_left_to_log_in_with() {
    let (mut client, mut server) = (Client::new(), Server::new());
    server.methods = "publickey";
    server.start();
    let result = run(&mut client, &mut server, usize::MAX);
    assert_eq!(result, Err(Error::NoAuthMethods));
    // No password for a server that did not ask for one, and it stays over.
    assert!(!client.events.contains(&"Password".into()));
    assert_eq!(client.runner.progress(), Err(Error::NoAuthMethods));
}

/// All passwords up to some length give packets of the same size.
#[test]
fn the_length_of_a_password_is_hidden() {
    let mut lengths = vec![];
    for password in ["x", "0123456789"] {
        let (mut client, mut server) = (Client::new(), Server::new());
        server.password = password;
        client.passwords = vec![password];
        server.start();
        run(&mut client, &mut server, usize::MAX).unwrap();
        lengths.push(server.lengths);
    }
    assert_eq!(lengths[0], lengths[1]);
}

#[test]
fn what_the_session_asks_for() {
    let (_, server) = connected();
    let requests: Vec<_> = server
        .got
        .iter()
        .filter_map(|p| match Packet::from_bytes(p) {
            Ok(Some(Packet::ChannelRequest(r))) => Some(r.req),
            _ => None,
        })
        .collect();
    assert_eq!(
        requests,
        [
            ChannelReqType::Pty(PtyReq {
                term: "xterm-256color",
                cols: 128,
                rows: 48,
                width: 0,
                height: 0,
                // IUTF8 on.
                modes: BinString(&[42, 0, 0, 0, 1, 0]),
            }),
            ChannelReqType::Environment(Environment {
                name: "LANG",
                value: "pl_PL.UTF-8",
            }),
            ChannelReqType::Shell,
        ]
    );
}

#[test]
fn servers_that_are_refused() {
    let strict = in_kexinit("kex-strict-s", "kex-strict-x");
    assert_eq!(strict, Err(Error::NoStrictKex));
    let no = |what| Err(Error::AlgoNoMatch(what));
    assert_eq!(in_kexinit("curve25519", "curve25518"), no("key exchange"));
    assert_eq!(in_kexinit("ssh-ed25519", "ssh-ed25518"), no("host key"));
    assert_eq!(in_kexinit("chacha20", "chacha12"), no("encryption"));
    assert_eq!(in_kexinit("none,", "nono,"), no("compression"));
}

/// Terrapin (CVE-2023-48795) and its relatives: nothing but the key exchange
/// before the first keys.
#[test]
fn extra_packets_in_the_first_key_exchange() {
    let ignore = encode(&Packet::Ignore(Ignore {
        data: BinString(b""),
    }));
    let debug = vec![4, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let unknown = vec![192, 1, 2];
    let ext_info = vec![7, 0, 0, 0, 0];
    let success = vec![52];
    for extra in [ignore.unwrap(), debug, unknown, ext_info, success] {
        for before in [KEXINIT, KEXREPLY, NEWKEYS] {
            let extra = extra.clone();
            let (client, result) = connect(move |p| {
                if p[0] == before {
                    vec![extra.clone(), p]
                } else {
                    vec![p]
                }
            });
            assert!(
                matches!(result, Err(Error::SSHProto(_))),
                "{before} {result:?}"
            );
            assert!(!client.events.contains(&"Username".into()));
        }
    }
}

/// Without its NEWKEYS the server is not believed; the client goes on waiting.
#[test]
fn missing_packets_in_the_key_exchange() {
    for (missing, fails) in [(KEXREPLY, true), (NEWKEYS, false)] {
        let (client, result) = connect(move |p| if p[0] == missing { vec![] } else { vec![p] });
        assert_eq!(result.is_err(), fails);
        assert!(!client.events.contains(&"Username".into()));
    }
}

/// The reply: 31, then the host key as a string of 51 bytes, the server's
/// share as one of 32, and the signature as one of 83.
#[test]
fn bad_key_exchange_replies() {
    let change = |f: fn(&mut Vec<u8>)| {
        let (client, result) = connect(move |mut p| {
            if p[0] == KEXREPLY {
                f(&mut p);
            }
            vec![p]
        });
        // The user is never asked about a key that is not proven.
        assert_eq!(client.host_key, None);
        result
    };
    const Q_S: usize = 1 + 4 + 51 + 4;
    assert_eq!(change(|p| p[Q_S..][..32].fill(0)), Err(Error::BadKex));
    // Another point of small order: 1.
    let one = |p: &mut Vec<u8>| {
        p[Q_S..][..32].fill(0);
        p[Q_S] = 1;
    };
    assert_eq!(change(one), Err(Error::BadKex));
    assert_eq!(change(|p| p[Q_S] ^= 1), Err(Error::BadSig));
    // The host key, the signature, and its type.
    assert_eq!(change(|p| p[Q_S - 5] ^= 1), Err(Error::BadSig));
    assert_eq!(change(|p| *p.last_mut().unwrap() ^= 1), Err(Error::BadSig));
    assert_eq!(change(|p| p[Q_S + 32 + 8] ^= 1), Err(Error::BadSig));
}

#[test]
fn nothing_goes_on_without_an_answer_to_the_host_key() {
    let (mut client, mut server) = (Client::new(), Server::new());
    client.accept = false;
    server.start();
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.events.last().unwrap(), "HostKey");
    assert_eq!(server.kexes, 0);
    assert!(server.got.is_empty());
    let key = client.host_key.unwrap();
    // A decision about another key does not count.
    assert!(client.runner.accept_host_key(&[0; 32]).is_err());
    client.runner.accept_host_key(&key).unwrap();
    assert!(client.runner.accept_host_key(&key).is_err());
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.screen, b"$ ");
}

#[test]
fn new_keys_while_data_flows() {
    let (mut client, mut server) = connected();
    for round in 1..4 {
        server.send_text(b"before ");
        server.start_kex();
        // Typed during the exchange: waits, but is not lost.
        let mut sent = client.runner.send_data(b"one ").unwrap();
        run(&mut client, &mut server, 13).unwrap();
        sent += client.runner.send_data(b"two ").unwrap();
        run(&mut client, &mut server, 13).unwrap();
        assert_eq!((sent, server.kexes), (8, 1 + round));
    }
    assert_eq!(server.typed, b"one two one two one two ");
    assert_eq!(client.screen, b"before one two ".repeat(3));
    // The host key is known now.
    assert!(client.events.iter().all(|e| e == "Calculated"));
}

#[test]
fn requests_wait_for_the_end_of_a_key_exchange() {
    let (mut client, mut server) = connected();
    server.start_kex();
    let n = client.runner.input(&server.out).unwrap();
    server.out.drain(..n);
    while client.runner.output().is_empty() {
        client.runner.progress().unwrap();
    }
    assert_eq!(client.runner.send_data(b"x"), Ok(0));
    client.runner.window_change(80, 24).unwrap();
    let got = server.got.len();
    // The server checks that nothing comes in between.
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(server.got.len(), got + 1);
    // But not without limit.
    server.start_kex();
    let n = client.runner.input(&server.out).unwrap();
    server.out.drain(..n);
    while client.runner.output().is_empty() {
        client.runner.progress().unwrap();
    }
    let sent = (0..1000).take_while(|i| client.runner.window_change(80, *i).is_ok());
    assert!((10..200).contains(&sent.count()));
    run(&mut client, &mut server, usize::MAX).unwrap();
}

#[test]
fn another_host_key_with_new_keys() {
    let (mut client, mut server) = connected();
    server.host = SigningKey::from_seed(&[8; 32]);
    server.start_kex();
    let result = run(&mut client, &mut server, usize::MAX);
    assert_eq!(result, Err(Error::HostKeyChanged));
}

#[test]
fn other_packets_during_a_later_key_exchange() {
    for (extra, fine) in [(vec![2, 0, 0, 0, 0], true), (vec![82], false)] {
        let (mut client, mut server) = connected();
        server.tamper = Box::new(move |p| match p[0] {
            KEXREPLY => vec![extra.clone(), p],
            _ => vec![p],
        });
        server.start_kex();
        assert_eq!(run(&mut client, &mut server, usize::MAX).is_ok(), fine);
    }
}

#[test]
fn a_lot_of_data() {
    let (mut client, mut server) = connected();
    server.echo = false;
    let text: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
    let mut left = &text[..];
    while !left.is_empty() {
        let len = left.len().min(server.window).min(MAX_PACKET as usize);
        assert!(len > 0, "the window stays shut");
        server.send_text(&left[..len]);
        left = &left[len..];
        run(&mut client, &mut server, usize::MAX).unwrap();
        // Exactly what was read is allowed again.
        assert!(server.window <= WINDOW as usize);
    }
    assert!(client.screen == text);

    // And the other way, up to the server's window.
    let mut sent = 0;
    loop {
        let n = client.runner.send_data(&text[sent..]).unwrap();
        run(&mut client, &mut server, usize::MAX).unwrap();
        sent += n;
        if n == 0 {
            break;
        }
    }
    assert_eq!(sent, 100_000);
    assert!(server.typed == text[..sent]);
}

/// While nobody reads, the server can send only as much as the window.
#[test]
fn unread_data_holds_the_server_back() {
    let (mut client, mut server) = connected();
    client.read = false;
    let given = server.window_given;
    server.send_text(&[b'x'; 5000]);
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.runner.data().len(), 5000);
    client.runner.consume_data(1);
    assert_eq!(client.runner.data().len(), 4999);
    assert_eq!(client.runner.input(b"more"), Ok(0));
    assert_eq!(server.window_given, given);
}

/// After our CLOSE no new room is given, so the window can be used up.
#[test]
fn more_data_than_allowed() {
    for (size, fine) in [(WINDOW, true), (WINDOW + 1, false)] {
        let (mut client, mut server) = connected();
        client.runner.close_session().unwrap();
        client.runner.progress().unwrap();
        // The prompt has used two bytes.
        let mut left = size as usize - 2;
        server.window = left;
        while left > 0 {
            let len = left.min(10_000);
            server.send_text(&vec![b'x'; len]);
            left -= len;
        }
        let result = run(&mut client, &mut server, usize::MAX);
        assert_eq!(result.is_ok(), fine, "{result:?}");
    }
}

#[test]
fn the_end_of_a_session() {
    let (mut client, mut server) = connected();
    server.send_text(b"bye");
    let exit = ChannelRequest {
        num: 0,
        want_reply: false,
        req: ChannelReqType::ExitStatus(ExitStatus { status: 3 }),
    };
    server.send(exit);
    server.send(ChannelEof { num: 0 });
    server.send(ChannelClose { num: 0 });
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.screen, b"bye");
    assert_eq!(client.events, ["SessionExit(Status(3))", "SessionClosed"]);
    // Our own CLOSE went out, once, and nothing more can be sent.
    let closes = server.got.iter().filter(|p| p[0] == 97).count();
    assert_eq!(closes, 1);
    assert_eq!(client.runner.send_data(b"x"), Ok(0));
    assert!(client.runner.window_change(1, 1).is_err());
}

#[test]
fn a_shell_ended_by_a_signal() {
    let (mut client, mut server) = connected();
    server.send(ChannelRequest {
        num: 0,
        want_reply: false,
        req: ChannelReqType::ExitSignal(ExitSignal {
            signal: "KILL",
            core: false,
            error: BinString(b"killed"),
            lang: BinString(b""),
        }),
    });
    server.send(ChannelClose { num: 0 });
    run(&mut client, &mut server, usize::MAX).unwrap();
    let events = ["SessionExit(Signal(\"KILL\"))", "SessionClosed"];
    assert_eq!(client.events, events);
}

/// The server asks for a new password instead of letting the user in.
#[test]
fn an_expired_password() {
    let (client, result) = connect(|p| match p[0] {
        52 => vec![[&[60][..], &[0, 0, 0, 3], b"old", &[0; 4]].concat()],
        _ => vec![p],
    });
    assert_eq!(result, Err(Error::PasswordExpired));
    assert_eq!(client.events.last().unwrap(), "Password");
}

#[test]
fn closing_from_our_side() {
    let (mut client, mut server) = connected();
    client.runner.close_session().unwrap();
    client.runner.close_session().unwrap();
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.events, ["SessionClosed"]);
    assert_eq!(server.got.iter().filter(|p| p[0] == 97).count(), 1);
    client.runner.disconnect(11, "bye").unwrap();
    server.input(client.runner.output());
    assert_eq!(server.got.last().unwrap()[0], 1);
    assert!(client.runner.progress().is_err());
}

#[test]
fn texts_from_the_server() {
    let (mut client, mut server) = (Client::new(), Server::new());
    server.tamper = Box::new(|p| {
        if p[0] == 51 {
            let banner = Packet::UserauthBanner(UserauthBanner {
                message: BinString(b"hi\x1b[m"),
                lang: BinString(b""),
            });
            vec![encode(&banner).unwrap(), p]
        } else {
            vec![p]
        }
    });
    server.start();
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert!(client.events.contains(&"Banner hi\\x1b[m".into()));
    server.tamper = Box::new(|p| vec![p]);
    server.send(Disconnect {
        reason: 2,
        desc: BinString(b"too bad"),
        lang: BinString(b""),
    });
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(client.events.last().unwrap(), "Disconnected 2 too bad");
}

/// Requests that we do not know or do not want are refused politely.
#[test]
fn requests_from_the_server() {
    let (mut client, mut server) = connected();
    let start = server.got.len();
    server.send(GlobalRequest {
        name: "keepalive@openssh.com",
        want_reply: true,
        details: Rest(b""),
    });
    server.send(GlobalRequest {
        name: "hostkeys-00@openssh.com",
        want_reply: false,
        details: Rest(b"abc"),
    });
    server.send(ChannelOpen {
        kind: "x11",
        sender_num: 5,
        initial_window: 1,
        max_packet: 1,
        details: Rest(b"abc"),
    });
    server.send(ChannelRequest {
        num: 0,
        want_reply: true,
        req: ChannelReqType::Unknown("what@example.com", Rest(b"")),
    });
    server.send_raw(&[192, 1]);
    let seq = server.seq_out - 1;
    run(&mut client, &mut server, usize::MAX).unwrap();
    let got: Vec<_> = server.got[start..]
        .iter()
        .map(|p| Packet::from_bytes(p).unwrap().unwrap())
        .collect();
    assert_eq!(got.len(), 4);
    assert_eq!(got[0], Packet::RequestFailure(RequestFailure {}));
    assert!(matches!(
        got[1],
        Packet::ChannelOpenFailure(ChannelOpenFailure { num: 5, .. })
    ));
    assert_eq!(got[2], Packet::ChannelFailure(ChannelFailure { num: 77 }));
    assert_eq!(got[3], Packet::Unimplemented(Unimplemented { seq }));

    client.runner.keepalive().unwrap();
    run(&mut client, &mut server, usize::MAX).unwrap();
    assert_eq!(server.got.last().unwrap()[0], 80);
}

/// Messages of the login after the login, and of the session before it.
#[test]
fn packets_at_the_wrong_time() {
    let failure = encode(&Packet::UserauthFailure(UserauthFailure {
        methods: NameList("password"),
        partial: false,
    }))
    .unwrap();
    for late in [failure, vec![52], vec![60, 0, 0, 0, 0]] {
        let (mut client, mut server) = connected();
        server.send_raw(&late);
        assert!(run(&mut client, &mut server, usize::MAX).is_err());
        assert!(client.events.is_empty());
    }
    let (client, result) = connect(|p| match p[0] {
        51 => vec![vec![80, 0, 0, 0, 1, b'x', 1]],
        _ => vec![p],
    });
    assert!(result.is_err());
    assert!(!client.events.contains(&"Key".into()));
    // A login that nobody asked for.
    let (client, result) = connect(|p| match p[0] {
        60 => vec![vec![52]],
        _ => vec![p],
    });
    assert_eq!(result, Ok(()));
    assert!(client.events.contains(&"Password".into()));
}

#[test]
fn refused_session_and_shell() {
    let (client, result) = connect(|p| match p[0] {
        91 => vec![
            encode(&Packet::ChannelOpenFailure(ChannelOpenFailure {
                num: 0,
                reason: 1,
                desc: BinString(b"no"),
                lang: BinString(b""),
            }))
            .unwrap(),
        ],
        _ => vec![p],
    });
    assert_eq!(result, Ok(()));
    assert_eq!(client.events.last().unwrap(), "SessionRefused no");
    let (client, result) = connect(|p| match p[0] {
        99 => vec![vec![100, 0, 0, 0, 0]],
        94 => vec![],
        _ => vec![p],
    });
    assert_eq!(result, Ok(()));
    assert_eq!(client.events.last().unwrap(), "ShellRefused");
}

#[test]
fn answers_to_questions_nobody_asked() {
    let mut runner = Runner::from_seed(&[0; 32]);
    assert!(runner.accept_host_key(&[0; 32]).is_err());
    assert!(runner.username("x").is_err());
    assert!(runner.key(None).is_err());
    assert!(runner.password(Some("x")).is_err());
    assert!(runner.open_session().is_err());
    assert!(runner.shell().is_err());
    assert!(runner.keepalive().is_err());
    assert_eq!(runner.send_data(b"x"), Ok(0));
    // None of this was final.
    assert!(runner.progress().is_ok());
    assert!(runner.output().starts_with(b"SSH-2.0-"));
}

#[test]
fn a_damaged_packet_ends_the_connection() {
    let (mut client, mut server) = connected();
    server.send_text(b"hello");
    let last = server.out.len() - 20;
    server.out[last] ^= 1;
    let result = run(&mut client, &mut server, usize::MAX);
    assert_eq!(result, Err(Error::BadDecrypt));
    assert_eq!(client.screen, b"");
}

#[test]
fn a_login_text_after_the_login() {
    let (mut client, mut server) = connected();
    server.send(UserauthBanner {
        message: BinString(b"enter your password again"),
        lang: BinString(b""),
    });
    assert!(run(&mut client, &mut server, usize::MAX).is_err());
    assert!(client.events.is_empty());
}

/// The server answers the question about the key with something else.
#[test]
fn wrong_answers_to_an_offered_key() {
    // Logged in without a signature; another key than the one offered (its
    // last byte is the last of the packet).
    let success: fn(&mut Vec<u8>) = |p| *p = vec![52];
    let other_key: fn(&mut Vec<u8>) = |p| *p.last_mut().unwrap() ^= 1;
    for change in [success, other_key] {
        let key = SigningKey::from_seed(&[5; 32]);
        let (mut client, mut server) = (Client::new(), Server::new());
        server.login_key = Some(*key.public());
        client.key = Some(Arc::new(key));
        server.tamper = Box::new(move |mut p| {
            if p[0] == 60 {
                change(&mut p);
            }
            vec![p]
        });
        server.start();
        let result = run(&mut client, &mut server, usize::MAX);
        assert!(matches!(result, Err(Error::SSHProto(_))), "{result:?}");
        assert_eq!(client.events.last().unwrap(), "Key");
    }
}

#[test]
fn data_after_the_end() {
    let (mut client, mut server) = connected();
    server.send(ChannelEof { num: 0 });
    server.send_text(b"more");
    let result = run(&mut client, &mut server, usize::MAX);
    assert_eq!(result, Err(Error::SSHProto("data after the end")));
}

#[test]
fn no_connection_without_random_numbers() {
    let mut random = vts_crypto::random::Random::new();
    assert!(Runner::new(&mut random).is_err());
}

#[test]
fn a_packet_over_our_maximum() {
    for (len, fine) in [(sunset::MAX_PACKET, true), (sunset::MAX_PACKET + 1, false)] {
        let (mut client, mut server) = connected();
        server.send_text(&vec![b'x'; len as usize]);
        assert_eq!(run(&mut client, &mut server, usize::MAX).is_ok(), fine);
    }
}
