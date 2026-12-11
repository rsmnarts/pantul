//! Pantul Android: the ADB host protocol client, the scrcpy server session,
//! control input, and the session wiring to `pantul-core`.
//!
//! Wire formats follow the documented AOSP `adb` host protocol and `scrcpy`
//! v5.0.1 server specification.

pub mod adb;
pub mod autoconnect;
pub mod client;
pub mod connect;
pub mod control;
pub mod devices;
pub mod fixture;
pub mod mirror;
pub mod remember;
pub mod scrcpy;
pub mod session;
pub mod wireless;

pub use autoconnect::{auto_connect, auto_connect_with_busy, Outcome};
pub use client::{AdbClient, AdbError, Serial, ServerStatus};
pub use connect::{plan, should_arm_wireless, usb_wireless_candidates, Help, Next};
pub use devices::{AdbDevice, Connection, DeviceState};
pub use remember::{Endpoint, Remembered};
pub use session::AndroidSession;
