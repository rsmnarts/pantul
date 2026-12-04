//! iOS clipboard over `com.apple.coredevice.pasteboardservice`.
//!
//! The service works over the same CoreDevice tunnel as the display stream, so
//! it needs no extra pairing: open the tunnel, connect the service, and read or
//! write the `general` pasteboard.

use idevice::services::core_device::PasteboardServiceClient;
use idevice::services::core_device::{PasteboardPayload, GENERAL_PASTEBOARD};
use idevice::ReadWrite;
use idevice::RsdService;

use crate::StartError;

fn runtime() -> Result<tokio::runtime::Runtime, StartError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| StartError::Other(format!("tokio runtime: {e}")))
}

/// Text on the device pasteboard, or `None` when it holds no plain text.
pub async fn read_text_async<R: ReadWrite>(
    client: &mut PasteboardServiceClient<R>,
) -> Result<Option<String>, String> {
    let snapshot = client
        .get(GENERAL_PASTEBOARD)
        .await
        .map_err(|e| format!("pasteboard read: {e}"))?;
    // The first inline text flavour wins; the device also carries image and
    // rich-content UTIs, which this phase does not use.
    for item in &snapshot.items {
        for entry in &item.data {
            if let PasteboardPayload::Inline(bytes) = &entry.payload {
                if entry.uti.starts_with("public.") && entry.uti.contains("text") {
                    if let Ok(text) = String::from_utf8(bytes.clone()) {
                        return Ok(Some(text));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// Replaces the device pasteboard with `text`.
pub async fn write_text_async<R: ReadWrite>(
    client: &mut PasteboardServiceClient<R>,
    text: &str,
) -> Result<(), String> {
    client
        .set_text(text, GENERAL_PASTEBOARD)
        .await
        .map_err(|e| format!("pasteboard write: {e}"))
}

/// Reads the device clipboard for `udid`.
pub fn read_text(udid: &str) -> Result<Option<String>, StartError> {
    let rt = runtime()?;
    rt.block_on(async {
        let (mut adapter, mut rsd) = crate::session::open_tunnel_parts(udid).await?;
        let mut client = PasteboardServiceClient::connect_rsd(&mut adapter, &mut rsd)
            .await
            .map_err(|e| StartError::Other(format!("pasteboard service: {e}")))?;
        read_text_async(&mut client)
            .await
            .map_err(StartError::Other)
    })
}

/// Writes `text` to the device clipboard for `udid`.
pub fn write_text(udid: &str, text: &str) -> Result<(), StartError> {
    let text = text.to_string();
    let rt = runtime()?;
    rt.block_on(async {
        let (mut adapter, mut rsd) = crate::session::open_tunnel_parts(udid).await?;
        let mut client = PasteboardServiceClient::connect_rsd(&mut adapter, &mut rsd)
            .await
            .map_err(|e| StartError::Other(format!("pasteboard service: {e}")))?;
        write_text_async(&mut client, &text)
            .await
            .map_err(StartError::Other)
    })
}

/// Captures the device screen as PNG bytes.
pub fn screenshot_png(udid: &str) -> Result<Vec<u8>, StartError> {
    capture(udid, true)
}

/// Captures the screen as JPEG bytes, for cheap repeated comparison.
///
/// A full PNG of a modern iPhone screen is around 600 KB; JPEG of the same
/// screen is a fraction of that, which is what makes polling affordable.
pub fn screenshot_jpeg(udid: &str) -> Result<Vec<u8>, StartError> {
    capture(udid, false)
}

fn capture(udid: &str, png: bool) -> Result<Vec<u8>, StartError> {
    use idevice::services::core_device::{ImageFormat, ScreenCaptureServiceClient};
    let rt = runtime()?;
    rt.block_on(async {
        let (mut adapter, mut rsd) = crate::session::open_tunnel_parts(udid).await?;
        let mut cap = ScreenCaptureServiceClient::connect_rsd(&mut adapter, &mut rsd)
            .await
            .map_err(|e| StartError::Other(format!("screenshot service: {e}")))?;
        let format = if png {
            ImageFormat::Png
        } else {
            ImageFormat::Jpeg
        };
        cap.take_screenshot(None, format)
            .await
            .map_err(|e| StartError::Other(format!("screenshot: {e}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_without_a_device_names_the_tunnel_step() {
        // No device attached: the failure must name usbmuxd, not panic.
        match read_text("00000000-0000000000000000") {
            Ok(_) => {}
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.contains("usbmuxd")
                        || msg.contains("not visible")
                        || msg.contains("tunnel"),
                    "unhelpful error: {msg}"
                );
            }
        }
    }
}
