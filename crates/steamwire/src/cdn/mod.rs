//! Content delivery (SteamKit2's `CDN` namespace): content servers, the CDN
//! client, depot manifests and chunk processing, and downloading whole depots
//! ([`depot`]).

pub mod chunk;
mod client;
pub mod depot;
mod manifest;
mod server;

pub use client::{build_url, is_private_address, CdnClient};
pub use depot::{DepotDownloader, DepotPlan, DownloadSummary, Progress};
pub use manifest::{ChunkData, DepotManifest, FileData};
pub use server::{ConnectionProtocol, Server};
