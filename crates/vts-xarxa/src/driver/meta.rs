//! Per-packet metadata.
//!
//! A [`PacketMeta`] is a small set of attributes that travels together with a packet
//! all the way through the stack.
//!
//! Every field has a corresponding Cargo feature. When none are enabled `PacketMeta` is zero-sized.
//!
//! Use cases:
//!
//! * **Tagging.** [`PacketMeta::id`] (`packetmeta-id`) is an opaque number you
//!   can use to correlate packets between the driver and sockets.
//! * **Receive timestamping.** [`PacketMeta::timestamp`] (`packetmeta-timestamp`)
//!   contains the time the packet was received, measured by the driver's own clock.
//! * **Transmit timestamping.** [`PacketMeta::request_timestamp`] asks the driver to
//!   timestamp a packet as it goes out. The result comes back through
//!   [`Driver::poll_tx_timestamp`](crate::Driver::poll_tx_timestamp), as a
//!   [`TxTimestamp`] tagged with the packet's `id`.

/// Metadata associated with a packet.
///
/// This struct is `#[non_exhaustive]`. Start from [`Default`] and set what you
/// care about:
///
/// ```
/// let mut meta = xarxa::driver::PacketMeta::default();
/// # #[cfg(feature = "packetmeta-id")] {
/// meta.id = 15;
/// # }
/// ```
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy, Default)]
#[non_exhaustive]
pub struct PacketMeta {}
