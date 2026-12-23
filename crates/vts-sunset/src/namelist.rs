//! Lists of algorithms, separated by commas (RFC 4251, section 5).

use crate::Result;
use crate::sshwire::{SSHDecode, SSHEncode, SSHSink, SSHSource};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameList<'a>(pub &'a str);

impl NameList<'_> {
    /// The algorithm to use: the first of `ours` (the client's order counts)
    /// that is in this list.
    pub(crate) fn first_match(&self, ours: &'static str) -> Option<&'static str> {
        ours.split(',').find(|name| self.has(name))
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.split(',').any(|n| n == name)
    }
}

impl SSHEncode for NameList<'_> {
    fn enc(&self, s: &mut dyn SSHSink) -> Result<()> {
        self.0.enc(s)
    }
}

impl<'a> SSHDecode<'a> for NameList<'a> {
    fn dec(s: &mut SSHSource<'a>) -> Result<Self> {
        Ok(NameList(SSHDecode::dec(s)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clients_order_counts() {
        assert_eq!(NameList("rho,cog").first_match("cog,rho"), Some("cog"));
        assert_eq!(NameList("woe").first_match("now,woe"), Some("woe"));
        assert_eq!(NameList("woe").first_match("cog,rho"), None);
        assert_eq!(NameList("").first_match("cog,rho"), None);
    }

    #[test]
    fn only_whole_names_match() {
        assert!(NameList("zzz,boo").has("boo"));
        assert!(!NameList("zzz,boo").has("zz"));
        assert!(!NameList("zz,more").has("zzz"));
        assert!(!NameList("").has("one"));
    }
}
