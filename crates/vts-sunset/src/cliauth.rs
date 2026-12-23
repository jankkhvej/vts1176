//! Logging in (RFC 4252): with a key if there is one, then with a password.

use alloc::{string::String, sync::Arc, vec::Vec};

use vts_crypto::{SigningKey, scrubbed};

use crate::packets::{
    AuthMethod, PubKey, ServiceRequest, UserauthFailure, UserauthPkOk, UserauthRequest,
};
use crate::sshnames::*;
use crate::sshwire::{BinString, Blob, SSHEncode, decode};
use crate::traffic::TrafSend;
use crate::{Error, Result};

const MAX_USERNAME: usize = 255;
const MAX_PASSWORD: usize = 1024;

enum State {
    Start,
    AskUsername,
    /// Asked the server what it accepts.
    Query,
    AskKey,
    /// Asked the server whether it accepts the key.
    KeyOffered(Arc<SigningKey>),
    /// It does.
    Sign(Arc<SigningKey>),
    KeySent,
    AskPassword,
    PasswordSent,
    Done,
}

/// A question for the user, or the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthEvent {
    Username,
    Key,
    Password,
}

pub(crate) struct CliAuth {
    state: State,
    username: String,
    try_key: bool,
    try_password: bool,
    /// The server accepts passwords.
    password_allowed: bool,
}

impl CliAuth {
    pub fn new() -> Self {
        CliAuth {
            state: State::Start,
            username: String::new(),
            try_key: true,
            try_password: true,
            password_allowed: false,
        }
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Called when the connection is encrypted.
    pub fn progress(&mut self) -> Option<AuthEvent> {
        if let State::Start = self.state {
            self.state = State::AskUsername;
            return Some(AuthEvent::Username);
        }
        None
    }

    pub fn username(&mut self, name: &str, s: &mut TrafSend) -> Result<()> {
        if !matches!(self.state, State::AskUsername) {
            return Err(Error::BadUsage("not asked for a user name"));
        }
        if name.len() > MAX_USERNAME {
            return Err(Error::BadUsage("user name too long"));
        }
        self.username = name.into();
        s.send(ServiceRequest {
            name: SSH_SERVICE_USERAUTH,
        })?;
        s.send(self.request(AuthMethod::None))?;
        self.state = State::Query;
        Ok(())
    }

    fn request<'a>(&'a self, method: AuthMethod<'a>) -> UserauthRequest<'a> {
        UserauthRequest {
            username: BinString(self.username.as_bytes()),
            service: SSH_SERVICE_CONNECTION,
            method,
        }
    }

    /// `None`: there is no (other) key. Returns the next question.
    pub fn key(
        &mut self,
        key: Option<Arc<SigningKey>>,
        s: &mut TrafSend,
    ) -> Result<Option<AuthEvent>> {
        if !matches!(self.state, State::AskKey) {
            return Err(Error::BadUsage("not asked for a key"));
        }
        let Some(key) = key else {
            self.try_key = false;
            return self.next(false).map(Some);
        };
        s.send(self.request(AuthMethod::PubKey(*key.public(), None)))?;
        self.state = State::KeyOffered(key);
        Ok(None)
    }

    /// `None`: there is no password; ends the attempt to log in. On
    /// [`Error::NoRoom`] try again later.
    pub fn password(&mut self, password: Option<&str>, s: &mut TrafSend) -> Result<()> {
        if !matches!(self.state, State::AskPassword) {
            return Err(Error::BadUsage("not asked for a password"));
        }
        let Some(password) = password else {
            self.try_password = false;
            return Err(Error::NoAuthMethods);
        };
        if password.len() > MAX_PASSWORD {
            return Err(Error::BadUsage("password too long"));
        }
        scrubbed(|| s.send_secret(self.request(AuthMethod::Password(password.as_bytes()))))?;
        self.state = State::PasswordSent;
        Ok(())
    }

    /// What to ask for next.
    fn next(&mut self, key_allowed: bool) -> Result<AuthEvent> {
        if self.try_key && key_allowed {
            self.state = State::AskKey;
            Ok(AuthEvent::Key)
        } else if self.try_password && self.password_allowed {
            self.state = State::AskPassword;
            Ok(AuthEvent::Password)
        } else {
            Err(Error::NoAuthMethods)
        }
    }

    pub fn failure(&mut self, p: &UserauthFailure) -> Result<AuthEvent> {
        match self.state {
            State::Query | State::KeyOffered(_) | State::KeySent | State::PasswordSent => {}
            _ => return Err(Error::SSHProto("unexpected USERAUTH_FAILURE")),
        }
        self.password_allowed = p.methods.has(SSH_AUTHMETHOD_PASSWORD);
        self.next(p.methods.has(SSH_AUTHMETHOD_PUBLICKEY))
    }

    pub fn success(&mut self) -> Result<()> {
        match self.state {
            State::Query | State::KeySent | State::PasswordSent => {
                self.state = State::Done;
                Ok(())
            }
            _ => Err(Error::SSHProto("unexpected USERAUTH_SUCCESS")),
        }
    }

    /// Message 60.
    pub fn auth60(&mut self, details: &[u8]) -> Result<()> {
        match &self.state {
            State::KeyOffered(key) => {
                let p: UserauthPkOk = decode(details)?;
                if p.key != Blob(PubKey::Ed25519(*key.public())) {
                    return Err(Error::SSHProto("answer for another key"));
                }
                self.state = State::Sign(key.clone());
                Ok(())
            }
            // PASSWD_CHANGEREQ.
            State::PasswordSent => Err(Error::PasswordExpired),
            _ => Err(Error::SSHProto("unexpected USERAUTH packet")),
        }
    }

    /// The slow part, in a call of its own. Returns whether there was one.
    pub fn sign(&mut self, sess_id: &[u8; 32], s: &mut TrafSend) -> Result<bool> {
        let State::Sign(key) = &self.state else {
            return Ok(false);
        };
        // RFC 4252, section 7.
        let mut message = Vec::new();
        BinString(sess_id).enc(&mut message)?;
        50u8.enc(&mut message)?;
        BinString(self.username.as_bytes()).enc(&mut message)?;
        SSH_SERVICE_CONNECTION.enc(&mut message)?;
        AuthMethod::enc_key(key.public(), true, &mut message)?;
        let signature = key.sign(&message);
        s.send(self.request(AuthMethod::PubKey(*key.public(), Some(signature))))?;
        self.state = State::KeySent;
        Ok(true)
    }
}
