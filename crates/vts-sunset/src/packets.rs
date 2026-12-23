//! The packets of SSH that a client with one session meets (RFC 4252, 4253,
//! 4254).
//!
//! Types that are chosen by a name on the wire keep the bytes of names they
//! do not know, so that an unknown request can be answered with "no".

use crate::sshnames::*;
use crate::sshwire::{BinString, Blob, SSHDecode, SSHEncode, SSHSink, SSHSource, decode};
use crate::{Error, NameList, Result};

/// A struct whose fields follow each other on the wire.
macro_rules! wire_struct {
    ($($(#[$meta:meta])* $name:ident $(<$life:lifetime>)? { $($(#[$doc:meta])* $field:ident: $type:ty,)* })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name $(<$life>)? { $($(#[$doc])* pub $field: $type,)* }

        impl $(<$life>)? SSHEncode for $name $(<$life>)? {
            fn enc(&self, _s: &mut dyn SSHSink) -> Result<()> {
                $(self.$field.enc(_s)?;)*
                Ok(())
            }
        }

        wire_struct!(@decode $name $(<$life>)? { $($field)* });
    )*};
    (@decode $name:ident { $($field:ident)* }) => {
        impl<'a> SSHDecode<'a> for $name {
            fn dec(_s: &mut SSHSource<'a>) -> Result<Self> {
                Ok($name { $($field: SSHDecode::dec(_s)?,)* })
            }
        }
    };
    (@decode $name:ident <$life:lifetime> { $($field:ident)* }) => {
        impl<$life> SSHDecode<$life> for $name<$life> {
            fn dec(_s: &mut SSHSource<$life>) -> Result<Self> {
                Ok($name { $($field: SSHDecode::dec(_s)?,)* })
            }
        }
    };
}

wire_struct! {
    KexInit<'a> {
        cookie: [u8; 16],
        kex: NameList<'a>,
        /// Kinds of signatures with the host key.
        hostsig: NameList<'a>,
        cipher_c2s: NameList<'a>,
        cipher_s2c: NameList<'a>,
        mac_c2s: NameList<'a>,
        mac_s2c: NameList<'a>,
        comp_c2s: NameList<'a>,
        comp_s2c: NameList<'a>,
        lang_c2s: NameList<'a>,
        lang_s2c: NameList<'a>,
        first_follows: bool,
        reserved: u32,
    }
    NewKeys {}
    KexDHInit<'a> { q_c: BinString<'a>, }
    KexDHReply<'a> {
        k_s: Blob<PubKey<'a>>,
        q_s: BinString<'a>,
        sig: Blob<Signature<'a>>,
    }

    Disconnect<'a> { reason: u32, desc: BinString<'a>, lang: BinString<'a>, }
    Ignore<'a> { data: BinString<'a>, }
    Unimplemented { seq: u32, }
    DebugPacket<'a> { always_display: bool, message: BinString<'a>, lang: BinString<'a>, }

    ServiceRequest<'a> { name: &'a str, }
    ServiceAccept<'a> { name: &'a str, }
    UserauthRequest<'a> { username: BinString<'a>, service: &'a str, method: AuthMethod<'a>, }
    UserauthFailure<'a> { methods: NameList<'a>, partial: bool, }
    UserauthSuccess {}
    UserauthBanner<'a> { message: BinString<'a>, lang: BinString<'a>, }
    /// Message 60 in answer to a key without a signature.
    UserauthPkOk<'a> { algo: &'a str, key: Blob<PubKey<'a>>, }

    ChannelOpen<'a> {
        kind: &'a str,
        sender_num: u32,
        initial_window: u32,
        max_packet: u32,
        /// Empty for a session.
        details: Rest<'a>,
    }
    ChannelOpenConfirmation {
        num: u32,
        sender_num: u32,
        initial_window: u32,
        max_packet: u32,
    }
    ChannelOpenFailure<'a> {
        num: u32,
        reason: u32,
        desc: BinString<'a>,
        lang: BinString<'a>,
    }
    ChannelWindowAdjust { num: u32, adjust: u32, }
    ChannelData<'a> { num: u32, data: BinString<'a>, }
    ChannelDataExt<'a> { num: u32, code: u32, data: BinString<'a>, }
    ChannelEof { num: u32, }
    ChannelClose { num: u32, }
    ChannelSuccess { num: u32, }
    ChannelFailure { num: u32, }

    GlobalRequest<'a> { name: &'a str, want_reply: bool, details: Rest<'a>, }
    RequestSuccess<'a> { details: Rest<'a>, }
    RequestFailure {}

    PtyReq<'a> {
        term: &'a str,
        cols: u32,
        rows: u32,
        width: u32,
        height: u32,
        modes: BinString<'a>,
    }
    WinChange { cols: u32, rows: u32, width: u32, height: u32, }
    Environment<'a> { name: &'a str, value: &'a str, }
    ExitStatus { status: u32, }
    ExitSignal<'a> { signal: &'a str, core: bool, error: BinString<'a>, lang: BinString<'a>, }
}

/// Everything up to the end of the packet or blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rest<'a>(pub &'a [u8]);

impl SSHEncode for Rest<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        s.push(self.0)
    }
}

impl<'a> SSHDecode<'a> for Rest<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(Rest(s.rest()))
    }
}

/// A public key, always in a [`Blob`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PubKey<'a> {
    Ed25519([u8; 32]),
    Unknown(&'a str, Rest<'a>),
}

impl SSHEncode for PubKey<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        match self {
            PubKey::Ed25519(key) => {
                SSH_NAME_ED25519.enc(s)?;
                BinString(key).enc(s)
            }
            PubKey::Unknown(name, rest) => {
                name.enc(s)?;
                rest.enc(s)
            }
        }
    }
}

impl<'a> SSHDecode<'a> for PubKey<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(match SSHDecode::dec(s)? {
            SSH_NAME_ED25519 => PubKey::Ed25519(Blob::dec(s)?.0),
            name => PubKey::Unknown(name, Rest::dec(s)?),
        })
    }
}

/// A signature, always in a [`Blob`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signature<'a> {
    Ed25519([u8; 64]),
    Unknown(&'a str, Rest<'a>),
}

impl SSHEncode for Signature<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        match self {
            Signature::Ed25519(signature) => {
                SSH_NAME_ED25519.enc(s)?;
                BinString(signature).enc(s)
            }
            Signature::Unknown(name, rest) => {
                name.enc(s)?;
                rest.enc(s)
            }
        }
    }
}

impl<'a> SSHDecode<'a> for Signature<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(match SSHDecode::dec(s)? {
            SSH_NAME_ED25519 => Signature::Ed25519(Blob::dec(s)?.0),
            name => Signature::Unknown(name, Rest::dec(s)?),
        })
    }
}

/// How to log in. No `Debug`: it can hold a password.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod<'a> {
    /// Only asks what the server accepts.
    None,
    Password(&'a [u8]),
    /// `None`: asks whether the server would accept the key.
    PubKey([u8; 32], Option<[u8; 64]>),
    Unknown(&'a str, Rest<'a>),
}

impl core::fmt::Debug for AuthMethod<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            AuthMethod::None => "None",
            AuthMethod::Password(_) => "Password",
            AuthMethod::PubKey(..) => "PubKey",
            AuthMethod::Unknown(name, _) => name,
        })
    }
}

impl AuthMethod<'_> {
    /// The part that is signed, too.
    pub(crate) fn enc_key(key: &[u8; 32], signed: bool, s: &mut dyn SSHSink) -> Result<()> {
        SSH_AUTHMETHOD_PUBLICKEY.enc(s)?;
        signed.enc(s)?;
        SSH_NAME_ED25519.enc(s)?;
        Blob(PubKey::Ed25519(*key)).enc(s)
    }
}

impl SSHEncode for AuthMethod<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        match self {
            AuthMethod::None => SSH_NAME_NONE.enc(s),
            AuthMethod::Password(password) => {
                SSH_AUTHMETHOD_PASSWORD.enc(s)?;
                false.enc(s)?;
                BinString(password).enc(s)
            }
            AuthMethod::PubKey(key, signature) => {
                Self::enc_key(key, signature.is_some(), s)?;
                match signature {
                    Some(signature) => Blob(Signature::Ed25519(*signature)).enc(s),
                    None => Ok(()),
                }
            }
            AuthMethod::Unknown(name, rest) => {
                name.enc(s)?;
                rest.enc(s)
            }
        }
    }
}

/// The client never gets this; it is here for the tests' server.
impl<'a> SSHDecode<'a> for AuthMethod<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(match SSHDecode::dec(s)? {
            SSH_NAME_NONE => AuthMethod::None,
            SSH_AUTHMETHOD_PASSWORD => {
                bool::dec(s)?;
                AuthMethod::Password(BinString::dec(s)?.0)
            }
            SSH_AUTHMETHOD_PUBLICKEY => {
                let signed = bool::dec(s)?;
                let _algo = <&str>::dec(s)?;
                let Blob(PubKey::Ed25519(key)) = SSHDecode::dec(s)? else {
                    return Err(Error::SSHProto("key type"));
                };
                let signature = match signed {
                    false => None,
                    true => match SSHDecode::dec(s)? {
                        Blob(Signature::Ed25519(signature)) => Some(signature),
                        _ => return Err(Error::SSHProto("signature type")),
                    },
                };
                AuthMethod::PubKey(key, signature)
            }
            name => AuthMethod::Unknown(name, Rest::dec(s)?),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelRequest<'a> {
    pub num: u32,
    pub want_reply: bool,
    pub req: ChannelReqType<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelReqType<'a> {
    Shell,
    Pty(PtyReq<'a>),
    WinChange(WinChange),
    Environment(Environment<'a>),
    ExitStatus(ExitStatus),
    ExitSignal(ExitSignal<'a>),
    Unknown(&'a str, Rest<'a>),
}

impl SSHEncode for ChannelRequest<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        use ChannelReqType::*;
        let (name, details): (&str, &dyn SSHEncode) = match &self.req {
            Shell => ("shell", &Rest(&[])),
            Pty(r) => ("pty-req", r),
            WinChange(r) => ("window-change", r),
            Environment(r) => ("env", r),
            ExitStatus(r) => ("exit-status", r),
            ExitSignal(r) => ("exit-signal", r),
            Unknown(name, r) => (name, r),
        };
        self.num.enc(s)?;
        name.enc(s)?;
        self.want_reply.enc(s)?;
        details.enc(s)
    }
}

impl<'a> SSHDecode<'a> for ChannelRequest<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        let num = SSHDecode::dec(s)?;
        let name = SSHDecode::dec(s)?;
        let want_reply = SSHDecode::dec(s)?;
        let req = match name {
            "shell" => ChannelReqType::Shell,
            "pty-req" => ChannelReqType::Pty(SSHDecode::dec(s)?),
            "window-change" => ChannelReqType::WinChange(SSHDecode::dec(s)?),
            "env" => ChannelReqType::Environment(SSHDecode::dec(s)?),
            "exit-status" => ChannelReqType::ExitStatus(SSHDecode::dec(s)?),
            "exit-signal" => ChannelReqType::ExitSignal(SSHDecode::dec(s)?),
            _ => ChannelReqType::Unknown(name, SSHDecode::dec(s)?),
        };
        Ok(ChannelRequest {
            num,
            want_reply,
            req,
        })
    }
}

/// When a packet may come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    /// At any time, except before the first keys are in use.
    All,
    /// Part of a key exchange.
    Kex,
    /// While logging in.
    Auth,
    /// After that.
    Sess,
}

macro_rules! messagetypes {
    ($($number:literal $name:ident $(<$life:lifetime>)? $category:ident,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Packet<'a> {
            $($name($name $(<$life>)?),)*
        }

        impl Packet<'_> {
            pub fn message_num(&self) -> u8 {
                match self { $(Packet::$name(_) => $number,)* }
            }

            pub fn category(&self) -> Category {
                match self { $(Packet::$name(_) => Category::$category,)* }
            }
        }

        impl SSHEncode for Packet<'_> {
            fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
                self.message_num().enc(s)?;
                match self { $(Packet::$name(p) => p.enc(s),)* }
            }
        }

        impl<'a> Packet<'a> {
            /// `None`: a kind of packet we do not know.
            pub fn from_bytes(payload: &'a [u8]) -> Result<Option<Self>> {
                let (number, body) = payload
                    .split_first()
                    .ok_or(Error::SSHProto("empty packet"))?;
                Ok(Some(match number {
                    $($number => Packet::$name(decode(body)?),)*
                    _ => return Ok(None),
                }))
            }
        }

        $(impl<'a> From<$name $(<$life>)?> for Packet<'a> {
            fn from(p: $name $(<$life>)?) -> Self {
                Packet::$name(p)
            }
        })*
    };
}

/// Message 60 means something else for each way to log in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Userauth60<'a>(pub Rest<'a>);

impl SSHEncode for Userauth60<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        self.0.enc(s)
    }
}

impl<'a> SSHDecode<'a> for Userauth60<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(Userauth60(Rest::dec(s)?))
    }
}

messagetypes! {
    1 Disconnect<'a> All,
    2 Ignore<'a> All,
    3 Unimplemented All,
    4 DebugPacket<'a> All,
    5 ServiceRequest<'a> Auth,
    6 ServiceAccept<'a> Auth,
    20 KexInit<'a> Kex,
    21 NewKeys Kex,
    30 KexDHInit<'a> Kex,
    31 KexDHReply<'a> Kex,
    50 UserauthRequest<'a> Auth,
    51 UserauthFailure<'a> Auth,
    52 UserauthSuccess Auth,
    53 UserauthBanner<'a> Auth,
    60 Userauth60<'a> Auth,
    80 GlobalRequest<'a> Sess,
    81 RequestSuccess<'a> Sess,
    82 RequestFailure Sess,
    90 ChannelOpen<'a> Sess,
    91 ChannelOpenConfirmation Sess,
    92 ChannelOpenFailure<'a> Sess,
    93 ChannelWindowAdjust Sess,
    94 ChannelData<'a> Sess,
    95 ChannelDataExt<'a> Sess,
    96 ChannelEof Sess,
    97 ChannelClose Sess,
    98 ChannelRequest<'a> Sess,
    99 ChannelSuccess Sess,
    100 ChannelFailure Sess,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sshwire::encode;

    #[track_caller]
    fn round_trip(p: Packet, bytes: &[u8]) {
        assert_eq!(encode(&p).unwrap(), bytes);
        assert_eq!(Packet::from_bytes(bytes), Ok(Some(p)));
        // Neither shorter nor longer (unless the end is open).
        for len in 0..bytes.len() {
            assert_ne!(Packet::from_bytes(&bytes[..len]), Ok(Some(p)));
        }
    }

    #[test]
    fn wire_format() {
        round_trip(
            Disconnect {
                reason: SSH_DISCONNECT_BY_APPLICATION,
                desc: BinString(b"bye"),
                lang: BinString(b""),
            }
            .into(),
            b"\x01\0\0\0\x0b\0\0\0\x03bye\0\0\0\0",
        );
        round_trip(
            ChannelRequest {
                num: 7,
                want_reply: true,
                req: ChannelReqType::Environment(Environment {
                    name: "LANG",
                    value: "C",
                }),
            }
            .into(),
            b"\x62\0\0\0\x07\0\0\0\x03env\x01\0\0\0\x04LANG\0\0\0\x01C",
        );
        round_trip(NewKeys {}.into(), b"\x15");
        round_trip(
            UserauthRequest {
                username: BinString(b"me"),
                service: "s",
                method: AuthMethod::Password(b"pw"),
            }
            .into(),
            b"\x32\0\0\0\x02me\0\0\0\x01s\0\0\0\x08password\0\0\0\0\x02pw",
        );
    }

    #[test]
    fn unknown_names_and_packets() {
        let p = Packet::from_bytes(b"\x62\0\0\0\0\0\0\0\x03x@y\x01abc");
        assert_eq!(
            p,
            Ok(Some(Packet::ChannelRequest(ChannelRequest {
                num: 0,
                want_reply: true,
                req: ChannelReqType::Unknown("x@y", Rest(b"abc")),
            })))
        );
        assert_eq!(Packet::from_bytes(&[192, 1, 2]), Ok(None));
        assert!(Packet::from_bytes(&[]).is_err());
        assert!(Packet::from_bytes(b"\x15x").is_err());
    }

    /// The length of a key or signature is part of its type.
    #[test]
    fn keys_of_the_wrong_length() {
        let key = encode(&Blob(PubKey::Ed25519([5; 32]))).unwrap();
        assert_eq!(decode(&key), Ok(Blob(PubKey::Ed25519([5; 32]))));
        let mut long = encode(&"ssh-ed25519").unwrap();
        long.extend(encode(&BinString(&[5; 33])).unwrap());
        assert!(decode::<PubKey>(&long).is_err());
    }

    #[test]
    fn a_password_is_not_printed() {
        let text = alloc::format!("{:?}", AuthMethod::Password(b"secret"));
        assert_eq!(text, "Password");
    }
}
