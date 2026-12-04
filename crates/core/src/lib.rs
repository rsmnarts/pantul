//! Pantul core: sessions, the device registry, settings and logging.
//!
//! The UI crate depends on this; the device crates (`pantul-android`,
//! `pantul-ios`, `pantul-airplay`) implement the session traits defined
//! here. All platform-specific work stays in `pantul-video` and
//! `pantul-audio`, behind their traits.

pub mod i18n;
pub mod logging;
pub mod session;
pub mod settings;
pub mod update;

pub use session::{DeviceId, DeviceInfo, DeviceKind, Session, SessionManager, SessionState};
