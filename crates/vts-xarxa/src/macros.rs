/// Unwrap a parse result in ingress code, returning early (with the function's
/// default return value) on a malformed packet.
macro_rules! check {
    ($e:expr) => {
        match $e {
            Ok(x) => x,
            Err(_) => {
                trace!("iface: malformed ingress packet");
                return Default::default();
            }
        }
    };
}

macro_rules! open_enum {
    (
        $( #[$enum_attr:meta] )*
        pub enum $name:ident($ty:ty) {
            $(
              $( #[$variant_attr:meta] )*
              $variant:ident = $value:expr
            ),+ $(,)?
        }
    ) => {
        $( #[$enum_attr] )*
        #[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Hash)]
        pub struct $name(pub $ty);

        #[allow(non_upper_case_globals)]
        impl $name {
            $(
              $( #[$variant_attr] )*
              pub const $variant: Self = Self($value);
            )*
        }

        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter) -> ::core::fmt::Result {
                match *self {
                    $( Self::$variant => f.write_str(stringify!($variant)), )*
                    Self(other) => write!(f, "0x{:01$x}", other, ::core::mem::size_of::<$ty>() * 2),
                }
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter) -> ::core::fmt::Result {
                ::core::fmt::Debug::fmt(self, f)
            }
        }

        impl ::core::convert::From<$ty> for $name {
            fn from(value: $ty) -> Self {
                Self(value)
            }
        }

        impl ::core::convert::From<$name> for $ty {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    }
}

/// Define a handle type over `config::index`, which holds the index type and its
/// `usize` conversions.
macro_rules! define_handle {
    ($(#[$m:meta])* $name:ident($($index:ident)::+)) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name($($index)::+::Index);

        impl $name {
            #[inline]
            pub(crate) const fn new(index: usize) -> Self {
                Self($($index)::+::from_usize(index))
            }

            #[inline]
            pub(crate) const fn index(self) -> usize {
                $($index)::+::to_usize(self.0)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use core::mem::size_of;

    /// Check a handle's size, and that `new`/`index` round-trip every index a
    /// full slab can hold.
    macro_rules! check_handle {
        ($handle:ty, $count:expr) => {
            let count: usize = $count;
            assert_eq!(size_of::<$handle>(), size_of::<usize>());
            for i in 0..count {
                let h = <$handle>::new(i);
                assert_eq!(h.index(), i);
                assert_eq!(h, <$handle>::new(i));
            }
        };
    }

    #[test]
    fn handle_sizes() {
        check_handle!(crate::iface::IfaceHandle, crate::config::IFACE_COUNT);
        check_handle!(crate::udp::UdpHandle, crate::config::UDP_SOCKET_COUNT);
        check_handle!(crate::tcp::TcpHandle, crate::config::TCP_SOCKET_COUNT);
        check_handle!(crate::dns::DnsQueryHandle, crate::config::DNS_MAX_QUERY_COUNT);
    }
}
