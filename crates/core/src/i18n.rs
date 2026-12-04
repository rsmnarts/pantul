//! Translations for everything the user reads.
//!
//! Two languages ship: English and Indonesian. A string is looked up by a
//! [`Key`], never by its English text, so a missing translation shows up in a
//! test rather than as English text in an Indonesian UI.

/// Every user-visible string in the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    // Launcher
    LookingForDevices,
    StatusPickDevice,
    StatusNoAndroid,
    StatusNoAndroidGuide,
    StatusAuthorizePhone,
    StatusPairCodeHint,
    StatusWirelessReady,
    StatusConnectingWireless,
    StatusNoIos,
    StatusNoIosGuide,
    Preferences,
    OpenFolder,
    Refresh,
    Airplay,
    Quit,
    DeviceMenu,
    StatusNeedOutputDir,
    StatusConnectingIos,
    StatusConnectThreadStopped,
    StatusPickDeviceFirst,
    StatusPickIosFirst,
    StartMirroring,
    Connect,
    Android,
    Ios,
    AirPlay,
    // Mirror window
    StatusStartingSession,
    StatusMirroring,
    StatusWaitingFirstFrame,
    StatusWaitingAirplay,
    StatusRecordingStarted,
    StatusRecordingSaved,
    StatusRecordingNothing,
    StatusRecordingFailed,
    StatusScreenshotSaved,
    StatusAutoShotOn,
    StatusAutoShotStopped,
    StatusAutoShotFailed,
    StatusScreenshotFailed,
    StatusClipboardCopied,
    StatusClipboardFailed,
    StatusAirplayRunning,
    StatusDeviceDisconnected,
    StatusStreamNotStarted,
    // Failures
    FailedIosSession,
    FailedIosHint,
    // Rail
    RailClose,
    RailRotate,
    RailFullscreen,
    RailAutosize,
    RailRecord,
    RailShot,
    RailAutoShot,
    RailClipboard,
    RailSound,
    RailVolumeUp,
    RailVolumeDown,
    RailPower,
    RailBack,
    RailHome,
    RailRecents,
    // Tray
    TrayShow,
    TrayQuit,
}

/// A language the app can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Id,
}

impl Lang {
    /// Parses a settings value; anything unknown falls back to English.
    pub fn from_tag(tag: &str) -> Self {
        match tag.split(['-', '_']).next().unwrap_or(tag) {
            "id" | "in" => Self::Id,
            _ => Self::En,
        }
    }

    /// The BCP-47 tag, which is what the settings file stores.
    pub fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Id => "id",
        }
    }
}

/// The translation of `key` in `lang`.
pub fn t(lang: Lang, key: Key) -> &'static str {
    match lang {
        Lang::En => en(key),
        Lang::Id => id(key),
    }
}

fn en(key: Key) -> &'static str {
    match key {
        Key::LookingForDevices => "Looking for devices…",
        Key::StatusPickDevice => "Pick a device, then Connect.",
        Key::StatusNoAndroid => {
            "No Android device found. Connect one with USB and enable USB debugging."
        }
        Key::StatusNoAndroidGuide => {
            "No phone yet. Easiest: plug in a USB cable and tap Allow on the phone — \
             Pantul will then switch it to Wi-Fi so you never need the cable again."
        }
        Key::StatusAuthorizePhone => "Look at your phone and tap Allow.",
        Key::StatusPairCodeHint => {
            "On the phone: Developer options › Wireless debugging › Pair device with code."
        }
        Key::StatusWirelessReady => "Connected over Wi-Fi. You can unplug the cable.",
        Key::StatusConnectingWireless => "Switching the phone to Wi-Fi…",
        Key::StatusNoIos => "No iPhone/iPad found. Connect one with USB and trust this computer.",
        Key::Preferences => "Preferences",
        Key::OpenFolder => "Open folder",
        Key::Refresh => "Refresh",
        Key::Airplay => "AirPlay",
        Key::Quit => "Quit Pantul",
        Key::DeviceMenu => "Device",
        Key::StatusNeedOutputDir => {
            "Choose a screenshot folder in Preferences first, then auto-screenshots can start."
        }
        Key::StatusNoIosGuide => {
            "No iPhone yet. Plug it in with a USB cable and tap Trust on the phone — \
             once trusted it also appears over Wi-Fi. No Developer Mode needed for \
             screenshots, clipboard, or AirPlay."
        }
        Key::StatusConnectingIos => "Connecting to the iPhone…",
        Key::StatusConnectThreadStopped => "The iOS connect thread stopped unexpectedly.",
        Key::StatusPickDeviceFirst => "Pick a device first.",
        Key::StatusPickIosFirst => "Pick an iPhone/iPad first.",
        Key::StartMirroring => "Start",
        Key::Connect => "Connect",
        Key::Android => "Android",
        Key::Ios => "iPhone / iPad",
        Key::AirPlay => "AirPlay",
        Key::StatusStartingSession => "Starting the session…",
        Key::StatusMirroring => "Mirroring",
        Key::StatusWaitingFirstFrame => "Waiting for the first frame…",
        Key::StatusWaitingAirplay => "Waiting for the iPhone to connect…",
        Key::StatusRecordingStarted => "Recording — starts at the next keyframe",
        Key::StatusRecordingSaved => "Recording saved: ",
        Key::StatusRecordingNothing => "Recording stopped (nothing captured yet)",
        Key::StatusRecordingFailed => "Recording failed: ",
        Key::StatusScreenshotSaved => "Screenshot saved: ",
        Key::StatusAutoShotOn => "Auto-screenshots on — saving to ",
        Key::StatusAutoShotStopped => "Auto-screenshots stopped",
        Key::StatusAutoShotFailed => "Auto-screenshots failed: ",
        Key::StatusScreenshotFailed => "Screenshot failed: ",
        Key::StatusClipboardCopied => "Copied to the device clipboard",
        Key::StatusClipboardFailed => "Clipboard failed: ",
        Key::StatusAirplayRunning => "The AirPlay receiver is already running.",
        Key::StatusDeviceDisconnected => "The device disconnected. Session ended.",
        Key::StatusStreamNotStarted => "The stream could not start.",
        Key::FailedIosSession => "Could not start the iOS session: ",
        Key::FailedIosHint => "Unlock the device, tap Trust on it, and try again.",
        Key::RailClose => "Close",
        Key::RailRotate => "Rotate",
        Key::RailFullscreen => "Fullscreen",
        Key::RailAutosize => "Autosize",
        Key::RailRecord => "Record",
        Key::RailShot => "Shot",
        Key::RailAutoShot => "Auto-shot",
        Key::RailClipboard => "Clipboard",
        Key::RailSound => "Sound",
        Key::RailVolumeUp => "Vol up",
        Key::RailVolumeDown => "Vol down",
        Key::RailPower => "Power",
        Key::RailBack => "Back",
        Key::RailHome => "Home",
        Key::RailRecents => "Recents",
        Key::TrayShow => "Show Pantul",
        Key::TrayQuit => "Quit",
    }
}

fn id(key: Key) -> &'static str {
    match key {
        Key::LookingForDevices => "Mencari perangkat…",
        Key::StatusPickDevice => "Pilih perangkat, lalu Connect.",
        Key::StatusNoAndroid => {
            "Perangkat Android tidak ditemukan. Sambungkan lewat USB dan aktifkan USB debugging."
        }
        Key::StatusNoAndroidGuide => {
            "Belum ada HP. Paling gampang: colok kabel USB lalu ketuk Izinkan di HP — \
             Pantul akan memindahkannya ke Wi-Fi supaya kabel tidak perlu lagi."
        }
        Key::StatusAuthorizePhone => "Lihat layar HP dan ketuk Izinkan.",
        Key::StatusPairCodeHint => {
            "Di HP: Opsi developer › Debugging nirkabel › Pasangkan perangkat dengan kode."
        }
        Key::StatusWirelessReady => "Tersambung lewat Wi-Fi. Kabelnya bisa dicabut.",
        Key::StatusConnectingWireless => "Memindahkan HP ke Wi-Fi…",
        Key::StatusNoIos => {
            "iPhone/iPad tidak ditemukan. Sambungkan lewat USB dan percayai komputer ini."
        }
        Key::Preferences => "Preferensi",
        Key::OpenFolder => "Buka folder",
        Key::Refresh => "Segarkan",
        Key::Airplay => "AirPlay",
        Key::Quit => "Keluar dari Pantul",
        Key::DeviceMenu => "Perangkat",
        Key::StatusNeedOutputDir => {
            "Pilih folder screenshot di Preferensi dulu, baru screenshot otomatis bisa jalan."
        }
        Key::StatusNoIosGuide => {
            "Belum ada iPhone. Colok kabel USB lalu ketuk Percayai di HP — setelah itu \
             iPhone juga muncul lewat Wi-Fi. Tidak perlu Developer Mode untuk \
             screenshot, clipboard, atau AirPlay."
        }
        Key::StatusConnectingIos => "Menyambungkan ke iPhone…",
        Key::StatusConnectThreadStopped => "Proses koneksi iOS berhenti tak terduga.",
        Key::StatusPickDeviceFirst => "Pilih perangkat dulu.",
        Key::StatusPickIosFirst => "Pilih iPhone/iPad dulu.",
        Key::StartMirroring => "Mulai",
        Key::Connect => "Connect",
        Key::Android => "Android",
        Key::Ios => "iPhone / iPad",
        Key::AirPlay => "AirPlay",
        Key::StatusStartingSession => "Memulai sesi…",
        Key::StatusMirroring => "Mencerminkan",
        Key::StatusWaitingFirstFrame => "Menunggu frame pertama…",
        Key::StatusWaitingAirplay => "Menunggu iPhone tersambung…",
        Key::StatusRecordingStarted => "Merekam — mulai pada keyframe berikutnya",
        Key::StatusRecordingSaved => "Rekaman tersimpan: ",
        Key::StatusRecordingNothing => "Rekaman berhenti (belum ada yang tertangkap)",
        Key::StatusRecordingFailed => "Rekaman gagal: ",
        Key::StatusScreenshotSaved => "Screenshot tersimpan: ",
        Key::StatusAutoShotOn => "Screenshot otomatis aktif — disimpan ke ",
        Key::StatusAutoShotStopped => "Screenshot otomatis dihentikan",
        Key::StatusAutoShotFailed => "Screenshot otomatis gagal: ",
        Key::StatusScreenshotFailed => "Screenshot gagal: ",
        Key::StatusClipboardCopied => "Disalin ke clipboard device",
        Key::StatusClipboardFailed => "Clipboard gagal: ",
        Key::StatusAirplayRunning => "Penerima AirPlay sudah berjalan.",
        Key::StatusDeviceDisconnected => "Device terputus. Sesi berakhir.",
        Key::StatusStreamNotStarted => "Stream tidak bisa dimulai.",
        Key::FailedIosSession => "Sesi iOS gagal dimulai: ",
        Key::FailedIosHint => "Buka kunci device, ketuk Trust, lalu coba lagi.",
        // Rail labels stay short: they sit beside a 16 px icon in a 76 px chip.
        Key::RailClose => "Tutup",
        Key::RailRotate => "Putar",
        Key::RailFullscreen => "Layar penuh",
        Key::RailAutosize => "Ukuran asli",
        Key::RailRecord => "Rekam",
        Key::RailShot => "Foto",
        Key::RailAutoShot => "Foto otomatis",
        Key::RailClipboard => "Clipboard",
        Key::RailSound => "Suara",
        Key::RailVolumeUp => "Vol naik",
        Key::RailVolumeDown => "Vol turun",
        Key::RailPower => "Daya",
        Key::RailBack => "Kembali",
        Key::RailHome => "Home",
        Key::RailRecents => "Terbaru",
        Key::TrayShow => "Tampilkan Pantul",
        Key::TrayQuit => "Keluar",
    }
}

/// Every key, so the completeness tests can walk all of them.
pub const ALL_KEYS: &[Key] = &[
    Key::LookingForDevices,
    Key::StatusPickDevice,
    Key::StatusNoAndroid,
    Key::StatusNoAndroidGuide,
    Key::StatusAuthorizePhone,
    Key::StatusPairCodeHint,
    Key::StatusWirelessReady,
    Key::StatusConnectingWireless,
    Key::StatusNoIos,
    Key::StatusNoIosGuide,
    Key::Preferences,
    Key::OpenFolder,
    Key::Refresh,
    Key::Airplay,
    Key::Quit,
    Key::DeviceMenu,
    Key::StatusNeedOutputDir,
    Key::StatusConnectingIos,
    Key::StatusConnectThreadStopped,
    Key::StatusPickDeviceFirst,
    Key::StatusPickIosFirst,
    Key::StartMirroring,
    Key::Connect,
    Key::Android,
    Key::Ios,
    Key::AirPlay,
    Key::StatusStartingSession,
    Key::StatusMirroring,
    Key::StatusWaitingFirstFrame,
    Key::StatusWaitingAirplay,
    Key::StatusRecordingStarted,
    Key::StatusRecordingSaved,
    Key::StatusRecordingNothing,
    Key::StatusRecordingFailed,
    Key::StatusScreenshotSaved,
    Key::StatusAutoShotOn,
    Key::StatusAutoShotStopped,
    Key::StatusAutoShotFailed,
    Key::StatusScreenshotFailed,
    Key::StatusClipboardCopied,
    Key::StatusClipboardFailed,
    Key::StatusAirplayRunning,
    Key::StatusDeviceDisconnected,
    Key::StatusStreamNotStarted,
    Key::FailedIosSession,
    Key::FailedIosHint,
    Key::RailClose,
    Key::RailRotate,
    Key::RailFullscreen,
    Key::RailAutosize,
    Key::RailRecord,
    Key::RailShot,
    Key::RailAutoShot,
    Key::RailClipboard,
    Key::RailSound,
    Key::RailVolumeUp,
    Key::RailVolumeDown,
    Key::RailPower,
    Key::RailBack,
    Key::RailHome,
    Key::RailRecents,
    Key::TrayShow,
    Key::TrayQuit,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_translated_in_both_languages() {
        for key in ALL_KEYS {
            for lang in [Lang::En, Lang::Id] {
                let text = t(lang, *key);
                assert!(!text.trim().is_empty(), "{key:?} is empty in {lang:?}");
            }
        }
    }

    #[test]
    fn indonesian_differs_where_it_should() {
        // A copy-paste English string is the usual way a translation rots.
        assert_ne!(
            t(Lang::En, Key::LookingForDevices),
            t(Lang::Id, Key::LookingForDevices)
        );
        assert_ne!(
            t(Lang::En, Key::StatusWaitingFirstFrame),
            t(Lang::Id, Key::StatusWaitingFirstFrame)
        );
        assert_ne!(
            t(Lang::En, Key::StatusRecordingSaved),
            t(Lang::Id, Key::StatusRecordingSaved)
        );
    }

    #[test]
    fn rail_labels_fit_beside_their_icon() {
        // Each rail button renders its label in a 100 px chip beside a 16 px
        // icon. A label long enough to elide would put the glyph back to being
        // the only complete signal — the exact defect the labels exist to fix.
        for lang in [Lang::En, Lang::Id] {
            for key in [
                Key::RailClose,
                Key::RailRotate,
                Key::RailFullscreen,
                Key::RailAutosize,
                Key::RailRecord,
                Key::RailShot,
                Key::RailAutoShot,
                Key::RailClipboard,
                Key::RailSound,
                Key::RailVolumeUp,
                Key::RailVolumeDown,
                Key::RailPower,
                Key::RailBack,
                Key::RailHome,
                Key::RailRecents,
            ] {
                let text = t(lang, key);
                assert!(
                    text.chars().count() <= 14,
                    "{key:?} in {lang:?} is {text:?}, too long for the rail chip"
                );
            }
        }
    }

    #[test]
    fn tags_map_to_languages() {
        assert_eq!(Lang::from_tag("id"), Lang::Id);
        assert_eq!(Lang::from_tag("in"), Lang::Id); // legacy Indonesian code
        assert_eq!(Lang::from_tag("id-ID"), Lang::Id);
        assert_eq!(Lang::from_tag("en"), Lang::En);
        assert_eq!(Lang::from_tag("en-US"), Lang::En);
        assert_eq!(Lang::from_tag("fr"), Lang::En); // unknown falls back
        assert_eq!(Lang::Id.tag(), "id");
        assert_eq!(Lang::En.tag(), "en");
    }
}
