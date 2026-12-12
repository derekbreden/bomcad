//! End-to-end encrypted Remote Access engine for Bomcad (`bomcad-remote-v1`).

pub mod api;
pub mod assets;
pub mod crypto;
pub mod host;
pub mod relay;
pub mod store;

pub use api::{ActiveMacView, OpenProject, OpenProjects};
pub use host::{HostEventCallback, PairCreation, RemoteManager, RemoteStatus, StartConfig};
pub use relay::LocalRelay;
pub use store::{DEFAULT_PAIR_TTL_SECONDS, DEFAULT_RELAY_URL, DEFAULT_WEB_URL, DeviceStore, DeviceSummary};
