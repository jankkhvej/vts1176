//! Reading and writing SSH's data types (RFC 4251, section 5).

use alloc::vec::Vec;
use core::fmt;

use crate::{Error, Result};

/// Where encoded bytes go.
pub trait SSHSink {
    fn push(&mut self, v: &[u8]) -> Result<()>;
}

pub trait SSHEncode {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()>;
}

/// Bytes of a packet that are still to be read.
pub struct SSHSource<'a>(&'a [u8]);

/// Everything a type decodes is checked against the bytes that are there;
/// nothing is allocated.
pub trait SSHDecode<'a>: Sized {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self>;
}

impl<'a> SSHSource<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        SSHSource(bytes)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self
            .0
            .split_at_checked(len)
            .ok_or(Error::SSHProto("packet too short"))?;
        self.0 = rest;
        Ok(taken)
    }

    /// All that is left.
    pub fn rest(&mut self) -> &'a [u8] {
        core::mem::take(&mut self.0)
    }
}

/// Decode a `T` that takes up all of `bytes`.
pub fn decode<'a, T: SSHDecode<'a>>(bytes: &'a [u8]) -> Result<T> {
    let mut s = SSHSource(bytes);
    let value = T::dec(&mut s)?;
    if s.0.is_empty() {
        Ok(value)
    } else {
        Err(Error::SSHProto("packet too long"))
    }
}

pub fn encode(value: &dyn SSHEncode) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    value.enc(&mut bytes)?;
    Ok(bytes)
}

impl SSHSink for Vec<u8> {
    fn push(&mut self, v: &[u8]) -> Result<()> {
        self.extend_from_slice(v);
        Ok(())
    }
}

/// Writes to the start of a slice.
pub(crate) struct EncodeBytes<'a> {
    pub target: &'a mut [u8],
    pub len: usize,
}

impl SSHSink for EncodeBytes<'_> {
    fn push(&mut self, v: &[u8]) -> Result<()> {
        let end = self.len.checked_add(v.len()).ok_or(Error::NoRoom)?;
        self.target
            .get_mut(self.len..end)
            .ok_or(Error::NoRoom)?
            .copy_from_slice(v);
        self.len = end;
        Ok(())
    }
}

impl SSHSink for vts_crypto::Sha256 {
    fn push(&mut self, v: &[u8]) -> Result<()> {
        self.update(v);
        Ok(())
    }
}

/// Counts only.
struct EncodeLen(usize);

impl SSHSink for EncodeLen {
    fn push(&mut self, v: &[u8]) -> Result<()> {
        self.0 += v.len();
        Ok(())
    }
}

/// A string of any bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BinString<'a>(pub &'a [u8]);

impl fmt::Debug for BinString<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BinString(len={})", self.0.len())
    }
}

impl SSHEncode for BinString<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        u32::try_from(self.0.len())
            .map_err(|_| Error::NoRoom)?
            .enc(s)?;
        s.push(self.0)
    }
}

impl<'a> SSHDecode<'a> for BinString<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        let len = u32::dec(s)?;
        Ok(BinString(s.take(len as usize)?))
    }
}

/// A name of the protocol: ASCII without control characters (RFC 4251,
/// section 6).
impl<'a> SSHDecode<'a> for &'a str {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        let bytes = BinString::dec(s)?.0;
        if bytes.iter().any(|b| !(0x20..0x7f).contains(b)) {
            return Err(Error::SSHProto("bad name"));
        }
        core::str::from_utf8(bytes).map_err(|_| Error::SSHProto("bad name"))
    }
}

impl SSHEncode for &str {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        BinString(self.as_bytes()).enc(s)
    }
}

/// A `T` packed into a string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blob<T>(pub T);

impl<T: SSHEncode> SSHEncode for Blob<T> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        let mut len = EncodeLen(0);
        self.0.enc(&mut len)?;
        u32::try_from(len.0).map_err(|_| Error::NoRoom)?.enc(s)?;
        self.0.enc(s)
    }
}

impl<'a, T: SSHDecode<'a>> SSHDecode<'a> for Blob<T> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(Blob(decode(BinString::dec(s)?.0)?))
    }
}

/// Write a secret of 32 bytes as SSH's `mpint`: without zeros in front, but
/// with one if the number would look negative. How many zeros there are
/// shows in the time this takes; the format leaves no choice.
#[expect(
    clippy::indexing_slicing,
    reason = "at most all of the 32 bytes are zero"
)]
#[expect(clippy::cast_possible_truncation, reason = "at most 32 bytes")]
pub(crate) fn enc_mpint(number: &[u8; 32], s: &mut dyn SSHSink) -> Result<()> {
    let zeros = number.iter().take_while(|b| **b == 0).count();
    let digits = &number[zeros..];
    let pad = digits.first().is_some_and(|b| b & 0x80 != 0);
    (digits.len() as u32 + u32::from(pad)).enc(s)?;
    if pad {
        0u8.enc(s)?;
    }
    s.push(digits)
}

impl SSHEncode for u8 {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        s.push(&[*self])
    }
}

impl<'a> SSHDecode<'a> for u8 {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        s.take(1)?
            .first()
            .copied()
            .ok_or(Error::SSHProto("packet too short"))
    }
}

impl SSHEncode for bool {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        u8::from(*self).enc(s)
    }
}

impl<'a> SSHDecode<'a> for bool {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(u8::dec(s)? != 0)
    }
}

impl SSHEncode for u32 {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        s.push(&self.to_be_bytes())
    }
}

impl<'a> SSHDecode<'a> for u32 {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(u32::from_be_bytes(SSHDecode::dec(s)?))
    }
}

/// No length in front.
impl<const N: usize> SSHEncode for [u8; N] {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        s.push(self)
    }
}

impl<'a, const N: usize> SSHDecode<'a> for [u8; N] {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        let mut bytes = [0; N];
        bytes.copy_from_slice(s.take(N)?);
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn strings() {
        assert_eq!(encode(&"ab").unwrap(), [0, 0, 0, 2, b'a', b'b']);
        assert_eq!(decode::<&str>(&[0, 0, 0, 1, b'x']), Ok("x"));
        for bad in [
            &[0, 0, 0, 2, b'x'][..],
            &[0, 0, 0, 1, b'\n'],
            &[0, 0, 0, 1, 0xff],
        ] {
            assert!(decode::<&str>(bad).is_err());
        }
        assert!(decode::<BinString>(&[0xff, 0xff, 0xff, 0xff, 1]).is_err());
        assert!(decode::<BinString>(&[0, 0, 0]).is_err());
        assert!(decode::<BinString>(&[0, 0, 0, 0, 1]).is_err());
    }

    #[test]
    fn a_blob_is_exactly_as_long_as_it_says() {
        let good = encode(&Blob("abc")).unwrap();
        assert_eq!(good, [0, 0, 0, 7, 0, 0, 0, 3, b'a', b'b', b'c']);
        assert_eq!(decode::<Blob<&str>>(&good), Ok(Blob("abc")));
        for length in [6, 8] {
            let mut bad = good.clone();
            bad[3] = length;
            bad.push(0);
            assert!(decode::<Blob<&str>>(&bad).is_err());
        }
    }

    /// The examples of RFC 4251, section 5, and the edges.
    #[test]
    fn mpints() {
        let check = |tail: &[u8], expect: &[u8]| {
            let mut number = [0; 32];
            number[32 - tail.len()..].copy_from_slice(tail);
            let mut out = Vec::new();
            enc_mpint(&number, &mut out).unwrap();
            assert_eq!(out, expect);
        };
        check(&[], &[0, 0, 0, 0]);
        check(&[0x80], &[0, 0, 0, 2, 0, 0x80]);
        check(
            &[0x09, 0xa3, 0x78, 0xf9, 0xb2, 0xe3, 0x32, 0xa7],
            &[0, 0, 0, 8, 0x09, 0xa3, 0x78, 0xf9, 0xb2, 0xe3, 0x32, 0xa7],
        );
        let mut full = vec![0, 0, 0, 33, 0];
        full.extend([0xff; 32]);
        check(&[0xff; 32], &full);
    }

    #[test]
    fn a_slice_that_is_too_small() {
        let mut target = [0; 7];
        for (text, fits) in [("", true), ("aaa", true), ("aaaa", false)] {
            let mut s = EncodeBytes {
                target: &mut target,
                len: 0,
            };
            assert_eq!(text.enc(&mut s).is_ok(), fits);
        }
    }
}
