//! The session: one channel with a terminal and a shell (RFC 4254).

use crate::packets::*;
use crate::sshwire::BinString;
use crate::traffic::TrafSend;
use crate::{Error, Result};

/// So much the server may send before we have read it.
pub const WINDOW: u32 = 64 * 1024;
/// Data per packet that we ask the server for. Decrypting a packet cannot be
/// interrupted, and 32 KB take 4.6 ms on the Pi.
pub const MAX_PACKET: u32 = 16 * 1024;
/// Our number for the channel. There is only one.
const NUM: u32 = 0;
/// The packet's number, the channel's, the data's length.
const DATA_HEADER: usize = 9;

/// Terminal modes: IUTF8 is on (RFC 8160), so that the host's line editing
/// deletes whole characters. The rest is up to the host.
const MODES: [u8; 6] = [42, 0, 0, 0, 1, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Unopened,
    Opening,
    Open,
    /// Refused, or closed by the server.
    Closed,
}

/// What a packet for the channel means to the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChanEvent {
    None,
    /// So many bytes at the end of the packet.
    Data(usize),
    Opened,
    Refused,
    ShellRefused,
    Exit,
    Closed,
}

pub(crate) struct Channel {
    state: State,
    /// The server's number for the channel.
    remote: u32,
    /// So much we may send, and at most so much in a packet.
    send_window: u32,
    send_max: u32,
    /// So much the server may send.
    recv_window: u32,
    /// So much has been read since we told the server last.
    consumed: u32,
    recv_eof: bool,
    sent_close: bool,
    /// The server has not answered the request for a shell yet.
    shell_asked: bool,
}

impl Channel {
    pub fn new() -> Self {
        Channel {
            state: State::Unopened,
            remote: 0,
            send_window: 0,
            send_max: 0,
            recv_window: WINDOW,
            consumed: 0,
            recv_eof: false,
            sent_close: false,
            shell_asked: false,
        }
    }

    pub fn open(&mut self, s: &mut TrafSend) -> Result<()> {
        if self.state != State::Unopened {
            return Err(Error::BadUsage("only one session"));
        }
        s.send(ChannelOpen {
            kind: "session",
            sender_num: NUM,
            initial_window: WINDOW,
            max_packet: MAX_PACKET,
            details: Rest(&[]),
        })?;
        self.state = State::Opening;
        Ok(())
    }

    fn can_send(&self) -> bool {
        self.state == State::Open && !self.sent_close
    }

    fn request(&self, req: ChannelReqType, want_reply: bool, s: &mut TrafSend) -> Result<()> {
        if !self.can_send() {
            return Err(Error::BadUsage("no open session"));
        }
        s.send(ChannelRequest {
            num: self.remote,
            want_reply,
            req,
        })
    }

    pub fn pty(&self, term: &str, cols: u32, rows: u32, s: &mut TrafSend) -> Result<()> {
        let pty = PtyReq {
            term,
            cols,
            rows,
            width: 0,
            height: 0,
            modes: BinString(&MODES),
        };
        self.request(ChannelReqType::Pty(pty), false, s)
    }

    pub fn env(&self, name: &str, value: &str, s: &mut TrafSend) -> Result<()> {
        let env = Environment { name, value };
        self.request(ChannelReqType::Environment(env), false, s)
    }

    pub fn shell(&mut self, s: &mut TrafSend) -> Result<()> {
        self.request(ChannelReqType::Shell, true, s)?;
        self.shell_asked = true;
        Ok(())
    }

    pub fn window_change(&self, cols: u32, rows: u32, s: &mut TrafSend) -> Result<()> {
        let size = WinChange {
            cols,
            rows,
            width: 0,
            height: 0,
        };
        self.request(ChannelReqType::WinChange(size), false, s)
    }

    /// How much data may be sent now.
    pub fn send_allowed(&self, s: &TrafSend) -> usize {
        if !self.can_send() {
            return 0;
        }
        let room = s.out.data_room().saturating_sub(DATA_HEADER);
        // Encrypting a packet cannot be interrupted either.
        let max = self.send_window.min(self.send_max).min(MAX_PACKET);
        room.min(max as usize)
    }

    /// Returns how much of `data` was sent.
    #[expect(clippy::indexing_slicing, reason = "not more than there is")]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "at most the window, which is a u32"
    )]
    pub fn send_data(&mut self, data: &[u8], s: &mut TrafSend) -> Result<usize> {
        let len = data.len().min(self.send_allowed(s));
        if len > 0 {
            s.send(ChannelData {
                num: self.remote,
                data: BinString(&data[..len]),
            })?;
            self.send_window -= len as u32;
        }
        Ok(len)
    }

    /// The caller has read `len` bytes.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "never more than the window"
    )]
    pub fn finished_read(&mut self, len: usize) {
        self.consumed += len as u32;
    }

    /// Let the server send as much as has been read. Without room for that
    /// packet it is done later.
    pub fn adjust_window(&mut self, s: &mut TrafSend) -> Result<()> {
        if self.consumed > WINDOW / 2 && self.can_send() {
            let adjust = ChannelWindowAdjust {
                num: self.remote,
                adjust: self.consumed,
            };
            match s.send(adjust) {
                Err(Error::NoRoom) => return Ok(()),
                result => result?,
            }
            self.recv_window += self.consumed;
            self.consumed = 0;
        }
        Ok(())
    }

    pub fn close(&mut self, s: &mut TrafSend) -> Result<()> {
        if self.can_send() {
            s.send(ChannelEof { num: self.remote })?;
            s.send(ChannelClose { num: self.remote })?;
            self.sent_close = true;
        }
        Ok(())
    }

    /// The channel's number is ours and it is open.
    fn check(&self, num: u32) -> Result<()> {
        if num == NUM && self.state == State::Open {
            Ok(())
        } else {
            Err(Error::SSHProto("no such channel"))
        }
    }

    fn data(&mut self, num: u32, len: usize) -> Result<ChanEvent> {
        self.check(num)?;
        if self.recv_eof {
            return Err(Error::SSHProto("data after the end"));
        }
        if len > MAX_PACKET as usize {
            return Err(Error::SSHProto("packet too large"));
        }
        self.recv_window = u32::try_from(len)
            .ok()
            .and_then(|len| self.recv_window.checked_sub(len))
            .ok_or(Error::SSHProto("more data than allowed"))?;
        Ok(match len {
            0 => ChanEvent::None,
            _ => ChanEvent::Data(len),
        })
    }

    pub fn dispatch(&mut self, p: &Packet, s: &mut TrafSend) -> Result<ChanEvent> {
        match p {
            Packet::ChannelOpenConfirmation(p) => {
                if p.num != NUM || self.state != State::Opening {
                    return Err(Error::SSHProto("no such channel"));
                }
                self.remote = p.sender_num;
                self.send_window = p.initial_window;
                self.send_max = p.max_packet;
                self.state = State::Open;
                return Ok(ChanEvent::Opened);
            }
            Packet::ChannelOpenFailure(p) => {
                if p.num != NUM || self.state != State::Opening {
                    return Err(Error::SSHProto("no such channel"));
                }
                self.state = State::Closed;
                return Ok(ChanEvent::Refused);
            }
            Packet::ChannelWindowAdjust(p) => {
                self.check(p.num)?;
                self.send_window = self
                    .send_window
                    .checked_add(p.adjust)
                    .ok_or(Error::SSHProto("window too large"))?;
            }
            Packet::ChannelData(p) => return self.data(p.num, p.data.0.len()),
            // Errors belong on the screen as well.
            Packet::ChannelDataExt(p) => return self.data(p.num, p.data.0.len()),
            Packet::ChannelEof(p) => {
                self.check(p.num)?;
                self.recv_eof = true;
            }
            Packet::ChannelClose(p) => {
                self.check(p.num)?;
                self.close(s)?;
                self.state = State::Closed;
                return Ok(ChanEvent::Closed);
            }
            Packet::ChannelRequest(p) => {
                self.check(p.num)?;
                if p.want_reply && !self.sent_close {
                    s.send(ChannelFailure { num: self.remote })?;
                }
                if matches!(
                    p.req,
                    ChannelReqType::ExitStatus(_) | ChannelReqType::ExitSignal(_)
                ) {
                    return Ok(ChanEvent::Exit);
                }
            }
            Packet::ChannelSuccess(p) => {
                self.check(p.num)?;
                self.shell_asked = false;
            }
            Packet::ChannelFailure(p) => {
                self.check(p.num)?;
                if core::mem::take(&mut self.shell_asked) {
                    return Ok(ChanEvent::ShellRefused);
                }
            }
            _ => return Err(Error::SSHProto("not for a channel")),
        }
        Ok(ChanEvent::None)
    }
}
