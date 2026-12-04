//! Sessions and the multi-device registry.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A device the app can mirror: Android phone/tablet or iPhone/iPad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Android,
    Ios,
}

/// Stable per-device id: the adb serial or the iOS UDID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId(pub String);

/// What the picker shows for one device.
#[derive(Clone, Debug, Default)]
pub struct DeviceInfo {
    pub name: Option<String>,
    pub model: Option<String>,
    pub os: Option<String>,
    pub kind: Option<DeviceKind>,
    pub wireless: bool,
}

/// Phase of one mirroring session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    Connecting,
    Streaming,
    Parked,
    Failed,
}

/// One connected device's live session.
pub trait Session: Send {
    fn id(&self) -> &DeviceId;
    fn state(&self) -> SessionState;
    fn stop(&mut self);
}

/// One live session, shared between the registry and the UI.
type SharedSession = Arc<Mutex<Box<dyn Session>>>;

/// Holds every live session, keyed by device — one session per device, several
/// devices at once. The UI shows one stage per device in later phases; this map
/// is the multi-device foundation.
#[derive(Default)]
pub struct SessionManager {
    sessions: Mutex<HashMap<DeviceId, SharedSession>>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, session: Box<dyn Session>) {
        let id = session.id().clone();
        self.sessions
            .lock()
            .unwrap()
            .insert(id, Arc::new(Mutex::new(session)));
    }

    /// Removes and stops the session of `id`.
    pub fn remove(&self, id: &DeviceId) -> bool {
        match self.sessions.lock().unwrap().remove(id) {
            Some(s) => {
                s.lock().unwrap().stop();
                true
            }
            None => false,
        }
    }

    pub fn get(&self, id: &DeviceId) -> Option<SharedSession> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn len(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(DeviceId, SessionState);

    impl Session for Fake {
        fn id(&self) -> &DeviceId {
            &self.0
        }
        fn state(&self) -> SessionState {
            self.1
        }
        fn stop(&mut self) {
            self.1 = SessionState::Idle;
        }
    }

    #[test]
    fn add_get_remove() {
        let m = SessionManager::new();
        let id = DeviceId("SERIAL01".into());
        m.add(Box::new(Fake(id.clone(), SessionState::Streaming)));
        assert_eq!(m.len(), 1);
        let s = m.get(&id).expect("session present");
        assert_eq!(s.lock().unwrap().state(), SessionState::Streaming);
        assert!(m.remove(&id));
        assert!(m.is_empty());
        assert!(m.get(&id).is_none());
        assert!(!m.remove(&id));
    }
}
