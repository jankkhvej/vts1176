use core::fmt;

/// Why the connection failed. All errors are final, except for `BadUsage` and
/// `NoRoom` from a method that answers a question or sends something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The other side does not speak SSH 2.0.
    NotSSH,
    /// No algorithm in common; what it would have been for.
    AlgoNoMatch(&'static str),
    /// The server does not offer strict key exchange (the fix for Terrapin,
    /// CVE-2023-48795).
    NoStrictKex,
    /// The server's part of the key exchange is unusable.
    BadKex,
    /// The server's signature is wrong: it does not own its host key.
    BadSig,
    /// The host key is not the one from the start of the connection.
    HostKeyChanged,
    HostKeyRejected,
    /// A packet was damaged or forged.
    BadDecrypt,
    /// A packet is longer than allowed (or its length damaged).
    BigPacket(usize),
    /// The server broke the protocol.
    SSHProto(&'static str),
    /// Nothing left to log in with that the server accepts.
    NoAuthMethods,
    /// The server wants a new password, which is not supported.
    PasswordExpired,
    /// No room to send this now.
    NoRoom,
    /// The caller made a mistake.
    BadUsage(&'static str),
}

pub type Result<T, E = Error> = core::result::Result<T, E>;

/// For the log. What the user sees comes from the string table.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotSSH => f.write_str("not an SSH 2.0 server"),
            Error::AlgoNoMatch(what) => write!(f, "no {what} algorithm in common"),
            Error::NoStrictKex => f.write_str("the server has no strict key exchange"),
            Error::BadKex => f.write_str("bad key exchange"),
            Error::BadSig => f.write_str("bad host signature"),
            Error::HostKeyChanged => f.write_str("the host key changed"),
            Error::HostKeyRejected => f.write_str("host key rejected"),
            Error::BadDecrypt => f.write_str("damaged packet"),
            Error::BigPacket(size) => write!(f, "packet of {size} bytes"),
            Error::SSHProto(what) => write!(f, "protocol error: {what}"),
            Error::NoAuthMethods => f.write_str("no way left to log in"),
            Error::PasswordExpired => f.write_str("the password has expired"),
            Error::NoRoom => f.write_str("no room to send"),
            Error::BadUsage(what) => write!(f, "bad use: {what}"),
        }
    }
}

impl core::error::Error for Error {}
