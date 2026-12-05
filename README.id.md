<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/pantul-logo-horizontal-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo/pantul-logo-horizontal-light.svg">
    <img alt="Pantul" src="assets/logo/pantul-logo-horizontal-light.svg" height="48">
  </picture>
</p>

[English](README.md) · **Bahasa Indonesia**

[![CI](https://github.com/rsmnarts/pantul/actions/workflows/ci.yml/badge.svg)](https://github.com/rsmnarts/pantul/actions/workflows/ci.yml)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2021%20stable-orange.svg)](rust-toolchain.toml)

**Layar HP-mu, langsung di desktop.** Aplikasi *screen mirroring* Android dan iOS berakselerasi *hardware* untuk **macOS dan Windows** — ditulis dengan Rust dan antarmuka *native* Slint dalam satu binari ringkas, tanpa WebView, dan tanpa telemetri.

---

## Fitur Utama

- **Android via USB & Wi-Fi** — Menggunakan `adb` resmi Google dan `scrcpy-server` tanpa modifikasi (diunduh otomatis saat pemakaian pertama & diverifikasi SHA-256). Dilengkapi perpindahan otomatis dari USB ke Wi-Fi, penyimpanan alamat nirkabel terakhir, serta *pairing* kode 6 digit langsung di aplikasi untuk Android 11+.
- **iPhone & iPad lewat Dua Jalur**:
  - **AirPlay Receiver (tanpa Developer Mode)** — Mengiklankan **Pantul** di jaringan lokal sehingga iPhone/iPad bisa langsung *mirror* dari *Control Center → Screen Mirroring*.
  - **CoreDevice / USB & Tunnel** — Dibangun di atas `idevice` dengan kriptografi Rust murni (tanpa butuh toolchain C di Windows) untuk deteksi perangkat, *screenshot* PNG langsung, *clipboard* dua arah, *mounting* Developer Disk Image, kontrol HID, dan *streaming* CoreDevice.
- **Multi-Perangkat Sekaligus** — Tampilkan layar Android dan iPhone (atau beberapa HP sekaligus) berdampingan, masing-masing di jendela sendiri dengan panel kontrol terpisah dan penataan posisi otomatis.
- **Kontrol Input Penuh** — Klik & geser *mouse/trackpad* layaknya sentuhan jari, ketik lewat *keyboard*, *scroll*, putar orientasi layar, atur volume, tombol daya, serta navigasi *Back / Home / Recents*.
- **Rekam Layar Tanpa Turun Kualitas (MP4 Remux)** — Membungkus langsung *bitstream* H.264 asli dari perangkat ke dalam kontainer `.mp4` tanpa *re-encode*. Beban CPU nyaris nol dan kualitas identik sumber.
- **Screenshot & Auto-Shot Cerdas** — Ambil tangkapan layar PNG instan, atau aktifkan **Auto-shot** untuk menyimpan PNG secara otomatis setiap kali tampilan layar berpindah dan animasi selesai berhenti.
- **Clipboard Dua Arah** — Salin teks di desktop lalu tempel di HP, atau sebaliknya (`arboard` ⇄ `scrcpy` / iOS `pasteboardservice`).
- **Integrasi Desktop Native** — Menu bar *native* OS (`muda`), ikon *system tray*, tampilan gelap yang bersih, dan dukungan dwibahasa (Inggris & Indonesia).

## Matriks Dukungan

Pantul hanya menampilkan tombol kontrol yang benar-benar didukung oleh jalur koneksi aktif:

| Fitur | Android (`scrcpy`) | iOS (`CoreDevice`) | iOS (`AirPlay`) |
|---|---|---|---|
| Deteksi Perangkat | ✅ USB + Wi-Fi + mDNS pairing | ✅ USB + Wi-Fi (`usbmuxd`) | ✅ mDNS (`_airplay._tcp`) |
| Video Mirroring | ✅ H.264 / HEVC | 🟡 Jalur iOS 27+ tersedia (lihat [`docs/IOS.md`](docs/IOS.md)) | 🟡 Receiver & stage siap (lihat [`docs/AIRPLAY.md`](docs/AIRPLAY.md)) |
| Audio ke Desktop | ✅ `cpal` jitter buffer latensi rendah | ➖ Direncanakan | ➖ Khusus video |
| Kontrol Sentuh & Keyboard | ✅ Penuh (`scrcpy` control) | ✅ USB HID lewat CoreDevice | ➖ Protokol satu arah (terima saja) |
| Rekam Layar MP4 (Remux) | ✅ Lossless H.264 remux | ➖ Menunggu tangkapan stream | ➖ Terima saja |
| Screenshot PNG | ✅ Dari frame layar | ✅ Lewat `screencaptureservice` | ✅ Dari frame layar |
| Auto-Screenshot Cerdas | ✅ Detektor perubahan layar | ✅ Diff thumbnail + PNG penuh | ✅ Detektor perubahan layar |
| Clipboard Dua Arah | ✅ Teks (lihat [catatan OEM](docs/FEATURES.md)) | ✅ Teks (`pasteboardservice`) | ➖ Terima saja |

### Backend Desktop

| Komponen | macOS | Windows |
|---|---|---|
| Hardware Video Decode | `VideoToolbox` | Media Foundation (`MFT`) |
| Kanvas Video (*Stage*) | `NSView` (`CAMetalLayer`) | Direct3D 11 child `HWND` |
| Output Audio | CoreAudio (`cpal`) | WASAPI (`cpal`) |
| Status Pengujian | ✅ Terverifikasi di perangkat fisik & fixture | 🟡 Lulus *cross-compile* & CI; pengujian perangkat fisik terbuka untuk kontributor |

## Mulai Cepat

### Prasyarat

- Toolchain **Rust `stable`** via [rustup](https://rustup.rs/).
- **Android**: Tidak perlu instalasi manual tambahan. Pantul memakai server `adb` yang sudah berjalan, atau mengunduh `platform-tools` resmi Google serta `scrcpy-server` secara otomatis saat pertama kali dipakai (lengkap dengan verifikasi SHA-256).
- **iOS (macOS)**: `usbmuxd` bawaan macOS langsung siap dipakai untuk perangkat yang sudah di-*Trust* maupun AirPlay. Jalur *streaming* CoreDevice iOS 17+ membutuhkan Developer Disk Image dari Xcode (`/Library/Developer/DeveloperDiskImages`).
- **iOS (Windows)**: Instal *Apple Devices* (atau iTunes) agar layanan `usbmuxd` tersedia.

### Build & Jalankan

```sh
git clone https://github.com/rsmnarts/pantul.git
cd pantul
cargo run --release -p pantul
```

### Menyambungkan Perangkat

1. **Pilih Folder Output (untuk Screenshot & Rekaman)**: Buka menu `Pantul → Preferences` untuk menentukan folder penyimpanan agar hasil tangkapan layar dan rekaman mudah ditemukan.
2. **Android**:
   - **Kabel USB (pertama kali)**: Aktifkan *USB debugging* di ponsel lalu colokkan kabel. Setelah menekan *Allow* di layar ponsel, Pantul otomatis memindahkannya ke mode Wi-Fi dan mengingat alamatnya sehingga kabel bisa dilepas.
   - **Tanpa Kabel (Android 11+)**: Buka *Developer options → Wireless debugging → Pair device with pairing code*. Pantul mendeteksi layanan mDNS secara otomatis dan menampilkan kolom kode 6 digit langsung di jendela utama.
3. **iPhone / iPad**:
   - **Tanpa Developer Mode**: Buka tab *iPhone*, klik **AirPlay**, lalu buka *Control Center → Screen Mirroring → Pantul* di iPhone/iPad.
   - **USB / CoreDevice**: Hubungkan iPhone dengan kabel sekali dan ketuk *Trust*. Pilih perangkat di tab *iPhone* untuk mengambil *screenshot*, sinkronisasi *clipboard* dua arah, atau memulai sesi CoreDevice.

### Mencoba Tanpa Perangkat Fisik

Pantul menyertakan *synthetic fixture* bawaan (video H.264 640×360 + audio stereo 440 Hz) untuk menguji *hardware decoder*, kanvas video, audio, dan mode multi-perangkat tanpa HP fisik:

```sh
# Satu jendela mirror
PANTUL_FIXTURE=apps/desktop/fixtures/synthetic-640x360.scrcpy cargo run -p pantul

# Dua jendela mirror berdampingan (multi-device)
PANTUL_FIXTURE="apps/desktop/fixtures/synthetic-640x360.scrcpy:apps/desktop/fixtures/synthetic-640x360.scrcpy" cargo run -p pantul
```

## Arsitektur Singkat

Pantul menjaga arah dependensi satu arah yang ketat di antara aplikasi desktop dan 8 *crate* internal:

```text
apps/desktop (pantul) ──▶ pantul-core ──▶ (tanpa dependensi internal)
      │                        ▲
      ├──▶ pantul-android ─────┤
      ├──▶ pantul-ios ─────────┤ (transport perangkat & implementasi sesi)
      ├──▶ pantul-airplay ─────┤
      ├──▶ pantul-clip ────────┤
      ├──▶ pantul-rec ────────▶ pantul-video
      ├──▶ pantul-video ───────┘ (VideoToolbox / Media Foundation + NSView / D3D11)
      └──▶ pantul-audio          (jitter buffer portabel + cpal sink)
```

Dokumentasi teknis selengkapnya tersedia di folder [`docs/`](docs/README.md) — mulai dari panduan kontributor [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md), [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), [`docs/CONNECTING.md`](docs/CONNECTING.md), [`docs/FEATURES.md`](docs/FEATURES.md), [`docs/AUTOSHOT.md`](docs/AUTOSHOT.md), [`docs/MULTI_DEVICE.md`](docs/MULTI_DEVICE.md), [`docs/IOS.md`](docs/IOS.md), [`docs/AIRPLAY.md`](docs/AIRPLAY.md), hingga [`docs/THIRD_PARTY.md`](docs/THIRD_PARTY.md).

## Privasi & Keamanan

- **100% Lokal**: Seluruh aliran video, audio, input, dan *clipboard* hanya berjalan secara lokal lewat kabel USB atau jaringan LAN kamu.
- **Tanpa Telemetri**: Tidak ada analitik, pelacak *crash*, akun, atau koneksi latar belakang tersembunyi.
- **Unduhan Terverifikasi**: Setiap komponen eksternal (`adb`, `scrcpy-server`, maupun rilis pembaruan) diverifikasi terhadap *checksum* SHA-256 sebelum diekstrak atau dijalankan. Lihat [`SECURITY.md`](SECURITY.md).

## Kontribusi

Kontribusi kode, laporan *bug*, maupun hasil pengujian di perangkat fisik sangat terbuka!

- Baca [`CONTRIBUTING.md`](CONTRIBUTING.md) untuk alur kerja dan syarat Pull Request.
- Pelajari [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) untuk peta navigasi *codebase* (*"Where Do I Edit?"*), cara menguji tanpa HP fisik, panduan *debugging*, serta daftar ide kontribusi awal.
- Patuhi [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

## Inspirasi & Apresiasi

Pantul dibangun di atas ekosistem *open-source* dan terinspirasi dari sejumlah proyek hebat di ranah *screen mirroring*:

- **[Genymobile/scrcpy](https://github.com/Genymobile/scrcpy)** (Apache-2.0) — `scrcpy-server` tanpa modifikasi serta inspirasi *mirroring* Android & rekaman *lossless*
- **[jkcoxson/idevice](https://github.com/jkcoxson/idevice)** (MIT) — Pustaka Rust murni untuk Apple `usbmuxd`, CoreDevice tunnel, DDI, dan layanan RSD
- **[rust-airplay](https://crates.io/crates/rust-airplay)** (GPL-3.0-or-later) — Protokol *receiver* AirPlay mirroring
- **[zenvyzenshiro/zenlink](https://github.com/zenvyzenshiro/zenlink)** (GPL-3.0) — Inspirasi arsitektur *mirroring* desktop dan desain *stage* Media Foundation / Direct3D 11 di Windows
- **[Derrors/iphone-control](https://github.com/Derrors/iphone-control)** (MIT) — Inspirasi negosiasi *display stream* CoreDevice iOS 27+ dan siklus *feedback* RTCP

## Lisensi

Dirilis di bawah lisensi **GNU General Public License v3.0 only** (`GPL-3.0-only`) — lihat [`LICENSE`](LICENSE) dan [`docs/THIRD_PARTY.md`](docs/THIRD_PARTY.md).
