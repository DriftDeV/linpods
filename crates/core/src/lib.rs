// Derived from WPods (https://github.com/FPNDev/wpods), Copyright (C) 2026 fpndev, GPL-3.0.
//! AirPods AAP protocol and BlueZ session (port of WPods Core and Nearby).

pub mod aap;
mod devices;
pub mod models;
pub mod nearby;
pub mod session;
pub mod state;

pub use aap::ProximityKeys;
pub use devices::{connect, connected_airpods_stream, disconnect};
pub use session::{Device, Event, Session, connected_airpods};
pub use state::SavedSettings;
