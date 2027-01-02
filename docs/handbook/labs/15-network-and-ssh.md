# Lab 15. Network and SSH

**Goal:** record what the terminal says on the network from the first packet on, watch it log in to a real SSH server, and play the bad host yourself.

**You need:** [lab 2](02-inside-the-kernel-image.md). Step 1 looks up a name on the internet. **Wait:** a few minutes.

**Chapters:** [16b](../16b-ethernet-over-usb.md), [20](../20-ethernet-to-tcp.md), [20b](../20b-tcp.md), [22](../22-ssh.md), [22b](../22b-ssh-login-and-shell.md), [23](../23-session.md).

## Steps

**1. Boot with a network adapter,** and let QEMU write down all frames.

```sh
scripts/run-qemu.sh --cmdline "vts.run=demo vts.dns=example.com" \
  -netdev user,id=lan -object filter-dump,id=dump,netdev=lan,file=../work/net.pcap \
  -device usb-hub,port=1 -device usb-net,netdev=lan,port=1.1
```

```text
...
usb: root port device 1, 0409:55aa, full speed: hub with 7 ports
...
network: address 10.0.2.15/24 from DHCP, router 10.0.2.2
network: DNS 10.0.2.3
network: example.com is at 172.66.147.243 104.20.23.154
usb: hub 1 port 1 device 2, 0525:a4a2, full speed: network adapter
network: link 100 Mbit/s full duplex
network: address fe80::5054:ff:fe12:3456/64
...
```

The real adapter of the board, a LAN9512, does not exist in QEMU. The kernel has [a second driver](../16b-ethernet-over-usb.md#a-second-adapter-for-the-emulator) for this one. The addresses of `example.com` change over time.

**2. Read the recording.** End QEMU after about 15 seconds, then:

```sh
tcpdump -nr ../work/net.pcap
```

```text
... IP 0.0.0.0.68 > 255.255.255.255.67: BOOTP/DHCP, Request from 52:54:00:12:34:56, length 262
... IP 10.0.2.2.67 > 255.255.255.255.68: BOOTP/DHCP, Reply, length 548
... IP 0.0.0.0.68 > 255.255.255.255.67: BOOTP/DHCP, Request from 52:54:00:12:34:56, length 274
... IP 10.0.2.2.67 > 255.255.255.255.68: BOOTP/DHCP, Reply, length 548
... ARP, Request who-has 10.0.2.3 (ff:ff:ff:ff:ff:ff) tell 10.0.2.15, length 46
... ARP, Reply 10.0.2.3 is-at 52:55:0a:00:02:03, length 50
... IP 10.0.2.15.44421 > 10.0.2.3.53: 14928+ A? example.com. (29)
... IP 10.0.2.3.53 > 10.0.2.15.44421: 14928 2/0/0 A 172.66.147.243, A 104.20.23.154 (61)
... IP6 :: > ff02::16: HBH ICMP6, multicast listener report v2, 1 group record(s), length 28
... IP6 :: > ff02::1:ff12:3456: ICMP6, neighbor solicitation, who has fe80::5054:ff:fe12:3456, length 32
... IP6 fe80::5054:ff:fe12:3456 > ff02::2: ICMP6, router solicitation, length 16
...
```

The time at the beginning of each line was left out. Find: the four steps of DHCP, the question for a hardware address before the first real packet, and the name lookup. Then find the terminal asking whether somebody else already has its IPv6 address.

**3. Log in.** This test starts the SSH server that belongs to macOS (`/usr/sbin/sshd`) on a free port of your own computer. The keys are made for this one run. You do not have to switch on "Remote Login".

```sh
cargo run -q -p vts-tools -- test --log ssh-session
```

```text
ok   ssh-session           10.3 s  SSH session with sshd
...
  ssh: test key in use
  ssh: host key SHA256:+GMdwskiOU+A18iXOzeK9Zflg0exQBPDE0PC3nK1JMw
  ssh: host key not saved
  ssh: logged in
  ssh: session open
  ssh: shell ended, status 7
  ssh: session closed
...
1 passed, 0 failed
```

Put your finger on the places in [the sequence diagram of chapter 22](../22-ssh.md) at which these lines are written.

**4. Meet the same host three times.** This test needs about half a minute:

```sh
cargo run -q -p vts-tools -- test --log known-hosts
```

```text
ok   known-hosts           33.2 s  host key kept on the SD card, with sshd
...
  ssh: host key SHA256:gc4prHoJoN+MA6XO7Gn+48miJWdjJkXC/6yyta74NRE
  ssh: host key saved
  ssh: logged in
...
  ssh: host key SHA256:gc4prHoJoN+MA6XO7Gn+48miJWdjJkXC/6yyta74NRE
  ssh: host key known
  ssh: logged in
...
  ssh: host key SHA256:sGVwo8N0SooLl5SNGvIo97C99Oxzo15dtqZkPFPjRho
  ssh: the host key is not the right one
  setup: the host's key is forgotten
  ssh: host key SHA256:sGVwo8N0SooLl5SNGvIo97C99Oxzo15dtqZkPFPjRho
  ssh: host key saved
  ssh: logged in
...
```

The third part begins with a new server that has another key. The [test](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite/ssh.rs#L175-L225) then presses the keys that make the menu forget the old one.

**5. Print without end, and press Ctrl+C.** In [`crates/vts-tools/src/suite/ssh.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-tools/src/suite/ssh.rs#L412-L430), change what the host does in the test `much_work`, and which key is pressed:

```diff
     let script = r#"#!/bin/sh
-stty -echo
-while :; do
-    printf 'x\033[65535b\033#8\033[2J\033[99S\033[3J\033c'
-done &
-read line
-kill $!
-echo "$line" >> "{out}"
+trap 'echo stopped; exit 0' INT
+while :; do echo "all work and no play"; done
 "#;
     let sshd = Sshd::new(script)?;
     // The report is about the second before it.
     let boot = accept(without_card(&sshd, &sshd.seed, CLOSED))
         .wait("ssh: session open")
         .wait(REPORT)
-        .on(REPORT, keys("a ret"));
+        .on(REPORT, keys("ctrl-c"));
```

```sh
cargo run -q -p vts-tools -- test --log much-work
```

```text
ok   much-work             15.4 s  output that is much work
...
  ssh: session open
...
  network: link 100 Mbit/s full duplex; received 10355 frames, 15279836 bytes, 0 bad; ...
...
  network: link 100 Mbit/s full duplex; received 21857 frames, 32355408 bytes, 0 bad; ...
  ssh: shell ended, status 0
  ssh: session closed
```

**6. Forge one byte.** The test [`bad_key_exchange_replies`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-sunset/tests/session.rs#L214-L243) damages the host's answer in the key exchange. Add a line for the very first byte, which says what kind of packet it is, and write down the error that you expect:

```diff
     assert_eq!(change(|p| p[Q_S] ^= 1), Err(Error::BadSig));
+    assert_eq!(change(|p| p[0] ^= 1), Err(Error::BadSig));
```

```sh
cargo test --locked -p vts-sunset --test session bad_key
```

```text
...
assertion `left == right` failed
  left: Err(SSHProto("packet too long"))
 right: Err(BadSig)
...
```

**7. Play one hostile server again.** In this test every server follows from its number, and you can call for one alone:

```sh
VTS_FIRST=1234 VTS_SCENARIOS=1 cargo test --locked -p vts-sunset --test broken_packets hostile -- --nocapture
```

```text
...
Seen { failed_in_kex: 0, failed_later: 0, logged_in: 1, sessions: 1, survived: 1, rekeyed: 0 }
...
test hostile_servers ... FAILED
...
```

It fails, because one server is not enough to reach everything that the test wants to have seen. Read the line `Seen`: server 1234 was let in, and the client survived it. Without the two variables, 1,500 servers play, and the test passes.

**8. A flood of pings.** Anybody on the network can ask the terminal for answers, so there is a limit for each kind. In [`crates/vts-xarxa/src/limit.rs`, line 70](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-xarxa/src/limit.rs#L68-L78), let all kinds share the first one:

```diff
-        let b = &mut self.buckets[answer as usize];
+        let b = &mut self.buckets[0];
```

```sh
cargo test --locked -p vts-xarxa --test limits
```

```text
...
assertion `left == right` failed: the burst
  left: [2, 2, 4, 2]
 right: [10, 10, 10, 10]
...
```

**9. A false answer from DNS.** Run `git restore .` first. An answer holds records, and each record says which name it is about. The terminal may use only the addresses of the name that it asked for. In [`crates/vts-xarxa/src/dns.rs`, line 441](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-xarxa/src/dns.rs#L437-L442), let a record about any name count:

```diff
                             Ok(false) => {
                                 trace!("answer name mismatch: {:?}", r);
-                                continue;
                             }
```

```sh
cargo test --locked -p vts-xarxa
```

All tests pass in version 0.2.0: none of them would notice. A test for this check, `a_dns_record_about_another_name_is_not_taken`, was added after it ([issue #277](https://github.com/jankkhvej/vts1176/issues/277)), so in a newer copy of the project a test fails here already. In both cases, write one of your own. Append to `crates/vts-xarxa/tests/spoofing.rs` a test in which the answer fits the question in everything, but its one record is about another name:

```rust
// not in the project
#[test]
fn an_address_of_another_name_is_not_taken() {
    let mut n = host(false);
    know_peer(&mut n, 1);
    let q = n.d.start_query(&mut n.s, "host.example", DnsType::A).unwrap();
    n.poll(2);
    let (port, query) = udp_out(&take(&mut n), 53).pop().unwrap();
    // The number and the question as they were asked, and one record.
    let mut b = query[..2].to_vec();
    b.extend([0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
    b.extend(&query[12..]);
    // The record is about "x.example": type A, class IN, 60 s, an address.
    b.extend(b"\x01x\x07example\0");
    b.extend([0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 5]);
    let udp = udp(&H4, &US4, 53, port, &b);
    give(&mut n, eth(MAC, PEER_MAC, 0x800, &ip4(H4, US4, 17, &udp)));
    n.poll(3);
    assert_eq!(n.d.get_query_result(q), Err(GetQueryResultError::Failed));
}
```

```sh
cargo test --locked -p vts-xarxa --test spoofing another
```

```text
...
assertion `left == right` failed
  left: Ok([V4(203.0.113.5)])
 right: Err(Failed)
...
```

Without the check, the terminal would take the address of another name for the one that it asked about, and connect to it. Put the check back with `git restore crates/vts-xarxa/src`, and the new test passes.

## What to notice

- In step 5 the host sent more than 32 MB, and Ctrl+C still arrived. The [way to the host is not the way from it](../22b-ssh-login-and-shell.md#who-may-send-how-much).
- In step 6 the signature was not even looked at. With another first byte the packet is a different message, and reading it as such ends with bytes left over.
- In step 8 each kind of question got only 2 to 4 answers in place of 10. With one common limit, a flood of pings would also silence the answers that the network needs in order to find the terminal.
- Step 9 is what "take a safeguard away" is good for. The code was right all the time. The tests could not have told you.

## If it fails

- **`tcpdump` shows nothing:** end QEMU first, so that the file is complete.
- **Step 1 shows no address of `example.com`:** your computer has no internet connection, or its DNS does not answer.
- **A test of steps 3 to 5 fails:** close other programs that need much computing time, and run it alone. The time limits are those of a real clock.

> [!WARNING]
> The log of steps 3 to 5 contains the name of your user account, in the line with `vts.ssh=`. Remove it before you show the log to others.

## Clean up

```sh
git restore .
```

Next: [lab 16](16-secrets-and-keys.md).
