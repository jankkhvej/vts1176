//! The key exchange: curve25519-sha256 (RFC 8731) with an ssh-ed25519 host key,
//! always strict (OpenSSH PROTOCOL, 1.10).
//!
//! The slow calculations are separate steps, one per call of
//! [`Kex::progress`], so that the caller's main loop can do other things in
//! between.

use alloc::{boxed::Box, vec::Vec};

use vts_crypto::ssh::PacketCipher;
use vts_crypto::{Secret, Sha256, ed25519_verify, scrubbed, x25519, x25519_public};

use crate::ident::OUR_VERSION;
use crate::packets::{KexDHInit, KexDHReply, KexInit, NewKeys, Packet, PubKey, Signature};
use crate::sshnames::*;
use crate::sshwire::{BinString, Blob, SSHEncode, enc_mpint, encode};
use crate::traffic::{RESERVE, TrafSend};
use crate::{Error, NameList, Result};

// What we offer; the first is preferred.
const KEXS: &str = "curve25519-sha256,curve25519-sha256@libssh.org";
const KEXS_AND_STRICT: &str =
    "curve25519-sha256,curve25519-sha256@libssh.org,kex-strict-c-v00@openssh.com";
const HOSTSIGS: &str = SSH_NAME_ED25519;
const CIPHERS: &str = SSH_NAME_CHAPOLY;
/// Never used, because the cipher has its own. OpenSSH does not look at it
/// either then, but the list should not be empty.
const MACS: &str = "hmac-sha2-256";
const COMPS: &str = SSH_NAME_NONE;

/// What a key exchange results in.
struct Output {
    /// The shared secret.
    k: Box<Secret<32>>,
    /// The hash of the whole exchange.
    h: [u8; 32],
}

struct Reply {
    host_key: [u8; 32],
    q_s: [u8; 32],
    signature: [u8; 64],
}

struct OurKey {
    secret: Box<Secret<32>>,
    public: [u8; 32],
}

enum State {
    Idle,
    /// Our KEXINIT has to be sent. The server's may have come before.
    Start {
        theirs: Option<Vec<u8>>,
    },
    /// Waiting for the server's KEXINIT.
    KexInit {
        ours: Vec<u8>,
    },
    /// Calculate our key and send it. The hash covers both versions and both
    /// KEXINITs so far.
    MakeKey {
        hash: Sha256,
    },
    KexDH {
        ours: OurKey,
        hash: Sha256,
    },
    /// The reply has come: calculate the shared secret.
    Shared {
        ours: OurKey,
        hash: Sha256,
        reply: Reply,
    },
    /// Check the signature of the host.
    Verify {
        output: Output,
        reply: Reply,
    },
    /// The signature is right. Is it the right host?
    AskHostKey {
        output: Output,
        host_key: [u8; 32],
    },
    /// Send our NEWKEYS.
    Finish {
        output: Output,
    },
    /// Waiting for the server's.
    NewKeys {
        output: Output,
    },
    /// While a step is being done, and for good after one has failed.
    Taken,
}

/// What [`Kex::progress`] has done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    Done,
    /// One of the slow calculations.
    Calculated,
    AskHostKey,
}

pub(crate) struct Kex {
    state: State,
    /// The hash of the first exchange: names the connection.
    pub sess_id: Option<[u8; 32]>,
    /// The accepted host key.
    host_key: Option<[u8; 32]>,
}

impl Kex {
    /// Starts at once.
    pub fn new() -> Self {
        Kex {
            state: State::Start { theirs: None },
            sess_id: None,
            host_key: None,
        }
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    /// Between the server's KEXINIT and its NEWKEYS, when it must send nothing
    /// but packets of the key exchange.
    pub fn is_receiving(&self) -> bool {
        !matches!(
            self.state,
            State::Idle | State::Start { theirs: None } | State::KexInit { .. }
        )
    }

    /// There is something to do before the next packet can be looked at.
    pub fn is_busy(&self) -> bool {
        matches!(
            self.state,
            State::Shared { .. }
                | State::Verify { .. }
                | State::AskHostKey { .. }
                | State::Finish { .. }
        )
    }

    fn take(&mut self) -> State {
        core::mem::replace(&mut self.state, State::Taken)
    }

    /// Do the next step, if it does not depend on the server.
    pub fn progress(&mut self, version: Option<&[u8]>, s: &mut TrafSend) -> Result<Step> {
        if self.is_idle() && s.keys.is_rekey_needed() {
            self.state = State::Start { theirs: None };
        }
        if s.out.room() < RESERVE / 2 {
            return Ok(Step::Nothing);
        }
        match self.take() {
            State::Start { theirs } => {
                let ours = kexinit(s)?;
                s.send_encoded(&ours)?;
                s.out.sending_kex = true;
                self.state = match theirs {
                    Some(theirs) => State::MakeKey {
                        hash: start_hash(version, &ours, &theirs)?,
                    },
                    None => State::KexInit { ours },
                };
                Ok(Step::Done)
            }
            State::MakeKey { hash } => {
                let ours = scrubbed(|| {
                    let mut secret = Box::new(Secret::zero());
                    s.random.fill(secret.expose_mut());
                    let public = x25519_public(secret.expose());
                    OurKey { secret, public }
                });
                s.send(KexDHInit {
                    q_c: BinString(&ours.public),
                })?;
                self.state = State::KexDH { ours, hash };
                Ok(Step::Calculated)
            }
            State::Shared { ours, hash, reply } => {
                let output = scrubbed(|| shared(&ours, hash, &reply))?;
                self.state = State::Verify { output, reply };
                Ok(Step::Calculated)
            }
            State::Verify { output, reply } => {
                if !ed25519_verify(&reply.host_key, &output.h, &reply.signature) {
                    return Err(Error::BadSig);
                }
                let host_key = reply.host_key;
                self.state = match self.host_key {
                    None => State::AskHostKey { output, host_key },
                    Some(first) if first == host_key => State::Finish { output },
                    Some(_) => return Err(Error::HostKeyChanged),
                };
                Ok(match self.host_key {
                    // The question comes with the result.
                    None => Step::AskHostKey,
                    Some(_) => Step::Calculated,
                })
            }
            State::Finish { output } => {
                s.send(NewKeys {})?;
                let sess_id = *self.sess_id.get_or_insert(output.h);
                s.keys.rekey_send(derive(&output, b'C', &sess_id));
                s.out.sending_kex = false;
                self.state = State::NewKeys { output };
                Ok(Step::Done)
            }
            waiting => {
                self.state = waiting;
                Ok(Step::Nothing)
            }
        }
    }

    pub fn asked_host_key(&self) -> Option<&[u8; 32]> {
        match &self.state {
            State::AskHostKey { host_key, .. } => Some(host_key),
            _ => None,
        }
    }

    pub fn accept_host_key(&mut self, accepted: &[u8; 32]) -> Result<()> {
        match self.take() {
            State::AskHostKey { output, host_key } if host_key == *accepted => {
                self.host_key = Some(host_key);
                self.state = State::Finish { output };
                Ok(())
            }
            other => {
                self.state = other;
                Err(Error::BadUsage("no host key to accept"))
            }
        }
    }

    /// `payload`: the same packet as it came, for the hash.
    pub fn handle_kexinit(
        &mut self,
        p: &KexInit,
        payload: &[u8],
        version: Option<&[u8]>,
        s: &TrafSend,
    ) -> Result<()> {
        if self.sess_id.is_none() {
            if !p.kex.has(SSH_NAME_STRICT_KEX_S) {
                return Err(Error::NoStrictKex);
            }
            // This was number 0.
            if s.keys.recv_seq() != 1 {
                return Err(Error::SSHProto("packets before the key exchange"));
            }
        }
        negotiate(p)?;
        self.state = match self.take() {
            State::Idle | State::Start { theirs: None } => State::Start {
                theirs: Some(payload.into()),
            },
            State::KexInit { ours } => State::MakeKey {
                hash: start_hash(version, &ours, payload)?,
            },
            _ => return Err(Error::SSHProto("second KEXINIT")),
        };
        Ok(())
    }

    pub fn handle_kexdhreply(&mut self, p: &KexDHReply) -> Result<()> {
        let State::KexDH { ours, hash } = self.take() else {
            return Err(Error::SSHProto("unexpected KEXDH_REPLY"));
        };
        let PubKey::Ed25519(host_key) = p.k_s.0 else {
            return Err(Error::BadSig);
        };
        let Signature::Ed25519(signature) = p.sig.0 else {
            return Err(Error::BadSig);
        };
        let q_s = p.q_s.0.try_into().map_err(|_| Error::BadKex)?;
        let reply = Reply {
            host_key,
            q_s,
            signature,
        };
        self.state = State::Shared { ours, hash, reply };
        Ok(())
    }

    pub fn handle_newkeys(&mut self, s: &mut TrafSend) -> Result<()> {
        let (State::NewKeys { output }, Some(sess_id)) = (self.take(), self.sess_id) else {
            return Err(Error::SSHProto("unexpected NEWKEYS"));
        };
        s.keys.rekey_recv(derive(&output, b'D', &sess_id));
        self.state = State::Idle;
        Ok(())
    }
}

/// Our KEXINIT, encoded.
fn kexinit(s: &mut TrafSend) -> Result<Vec<u8>> {
    let mut cookie = [0; 16];
    s.random.fill(&mut cookie);
    encode(&Packet::KexInit(KexInit {
        cookie,
        kex: NameList(KEXS_AND_STRICT),
        hostsig: NameList(HOSTSIGS),
        cipher_c2s: NameList(CIPHERS),
        cipher_s2c: NameList(CIPHERS),
        mac_c2s: NameList(MACS),
        mac_s2c: NameList(MACS),
        comp_c2s: NameList(COMPS),
        comp_s2c: NameList(COMPS),
        lang_c2s: NameList(""),
        lang_s2c: NameList(""),
        first_follows: false,
        reserved: 0,
    }))
}

/// There is only one choice for everything, so this only looks whether the
/// server has it as well.
fn negotiate(p: &KexInit) -> Result<()> {
    for (theirs, ours, what) in [
        (&p.kex, KEXS, "key exchange"),
        (&p.hostsig, HOSTSIGS, "host key"),
        (&p.cipher_c2s, CIPHERS, "encryption"),
        (&p.cipher_s2c, CIPHERS, "encryption"),
        (&p.comp_c2s, COMPS, "compression"),
        (&p.comp_s2c, COMPS, "compression"),
    ] {
        theirs.first_match(ours).ok_or(Error::AlgoNoMatch(what))?;
    }
    // A server cannot guess the reply to a key it has not seen.
    if p.first_follows {
        return Err(Error::SSHProto("guessed key exchange"));
    }
    Ok(())
}

/// The first part of the exchange hash (RFC 4253, section 8).
fn start_hash(version: Option<&[u8]>, ours: &[u8], theirs: &[u8]) -> Result<Sha256> {
    let version = version.ok_or(Error::NotSSH)?;
    let mut hash = Sha256::new();
    for part in [OUR_VERSION.as_bytes(), version, ours, theirs] {
        BinString(part).enc(&mut hash)?;
    }
    Ok(hash)
}

/// The shared secret, and the hash of all.
fn shared(ours: &OurKey, mut hash: Sha256, reply: &Reply) -> Result<Output> {
    // `None`: all zeros (RFC 8731, section 3).
    let k = x25519(ours.secret.expose(), &reply.q_s).ok_or(Error::BadKex)?;
    let k = Box::new(k);
    Blob(PubKey::Ed25519(reply.host_key)).enc(&mut hash)?;
    BinString(&ours.public).enc(&mut hash)?;
    BinString(&reply.q_s).enc(&mut hash)?;
    enc_mpint(k.expose(), &mut hash)?;
    let h = hash.digest();
    Ok(Output { k, h })
}

/// The cipher of one direction (RFC 4253, 7.2): 'C' for what the client sends,
/// 'D' for the server.
fn derive(output: &Output, letter: u8, sess_id: &[u8; 32]) -> Box<PacketCipher> {
    scrubbed(|| {
        let start = || {
            let mut hash = Sha256::new();
            #[expect(clippy::expect_used, reason = "a hash cannot run out of room")]
            enc_mpint(output.k.expose(), &mut hash).expect("a hash takes everything");
            hash.update(&output.h);
            hash
        };
        let mut keys = Secret::<64>::zero();
        let (first, second) = keys.expose_mut().split_at_mut(32);
        let mut hash = start();
        hash.update(&[letter]);
        hash.update(sess_id);
        first.copy_from_slice(&hash.digest());
        let mut hash = start();
        hash.update(first);
        second.copy_from_slice(&hash.digest());
        Box::new(PacketCipher::new(&keys))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_is_what_we_can_do() {
        let (kexs, strict) = KEXS_AND_STRICT.rsplit_once(',').unwrap();
        assert_eq!((kexs, strict), (KEXS, SSH_NAME_STRICT_KEX_C));
        for name in KEXS.split(',') {
            assert!([SSH_NAME_CURVE25519, SSH_NAME_CURVE25519_LIBSSH].contains(&name));
        }
    }
}
