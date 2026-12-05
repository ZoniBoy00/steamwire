//! Developer tools for steamwire, ported from SteamKit2's `Resources`:
//!
//! - [`nethook`]: reads NetHook dumps and decodes every message into a
//!   tree (NetHookAnalyzer2, as a library and CLI rather than a GUI).
//! - [`protodump`]: finds serialized protobuf descriptors in binaries and
//!   writes them back as `.proto` files (ProtobufDumper).
//! - [`cs2json`]: CS2 items, inventories and matches as JSON, and the
//!   difference between two inventory snapshots.
//! - [`protocol`]: moves `proto/` and `steamd/` to a newer SteamKit2 and
//!   lists the changed messages, enums and services.
//! - [`glob`]: the file name patterns of the depot downloader's CLI, which
//!   is built on `steamwire::cdn::depot`.

pub mod cs2json;
pub mod glob;
pub mod nethook;
pub mod protocol;
pub mod protodump;
pub mod tree;
mod wire;
