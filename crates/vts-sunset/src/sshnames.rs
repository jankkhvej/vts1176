//! Names and numbers of the protocol, with the documents they come from.

/// RFC 8731.
pub const SSH_NAME_CURVE25519: &str = "curve25519-sha256";
/// Its name before there was an RFC.
pub const SSH_NAME_CURVE25519_LIBSSH: &str = "curve25519-sha256@libssh.org";
/// OpenSSH PROTOCOL, 1.10: strict key exchange.
pub const SSH_NAME_STRICT_KEX_S: &str = "kex-strict-s-v00@openssh.com";
pub const SSH_NAME_STRICT_KEX_C: &str = "kex-strict-c-v00@openssh.com";
/// RFC 8709.
pub const SSH_NAME_ED25519: &str = "ssh-ed25519";
/// OpenSSH PROTOCOL.chacha20poly1305.
pub const SSH_NAME_CHAPOLY: &str = "chacha20-poly1305@openssh.com";
/// RFC 4253.
pub const SSH_NAME_NONE: &str = "none";

/// RFC 4252.
pub const SSH_SERVICE_USERAUTH: &str = "ssh-userauth";
/// RFC 4254.
pub const SSH_SERVICE_CONNECTION: &str = "ssh-connection";
/// RFC 4252.
pub const SSH_AUTHMETHOD_PASSWORD: &str = "password";
pub const SSH_AUTHMETHOD_PUBLICKEY: &str = "publickey";

/// OpenSSH sends this to see whether the other side is alive; any answer
/// will do.
pub const SSH_REQUEST_KEEPALIVE: &str = "keepalive@openssh.com";

/// RFC 4254, 5.1.
pub const SSH_OPEN_ADMINISTRATIVELY_PROHIBITED: u32 = 1;

/// RFC 4253, 11.1.
pub const SSH_DISCONNECT_PROTOCOL_ERROR: u32 = 2;
pub const SSH_DISCONNECT_KEY_EXCHANGE_FAILED: u32 = 3;
pub const SSH_DISCONNECT_HOST_KEY_NOT_VERIFIABLE: u32 = 9;
pub const SSH_DISCONNECT_BY_APPLICATION: u32 = 11;
