//! Prints what an iPhone actually advertises over CoreDevice, so a "cannot
//! mirror" report can be answered with the device's own numbers instead of a
//! guess.
//!
//! Usage: cargo run -p pantul-ios --example ios_probe -- <udid>
//!        (list UDIDs with `xcrun devicectl list devices`)

use idevice::services::rsd::RsdHandshake;
use idevice::usbmuxd::{UsbmuxdAddr, UsbmuxdConnection};
use idevice::IdeviceService;

fn main() {
    let Some(udid) = std::env::args().nth(1) else {
        eprintln!("usage: ios_probe <udid>");
        std::process::exit(2);
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    if let Err(e) = rt.block_on(probe(&udid)) {
        eprintln!("probe failed: {e}");
        std::process::exit(1);
    }
}

async fn probe(udid: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut conn = UsbmuxdConnection::default().await?;
    let dev = conn.get_device(udid).await?;
    let provider = dev.to_provider(UsbmuxdAddr::default(), "pantul");
    let proxy = idevice::services::core_device_proxy::CoreDeviceProxy::connect(&provider).await?;
    let rsd_port = proxy.tunnel_info().server_rsd_port;
    let mut adapter = proxy.create_software_tunnel()?.to_async_handle();
    let rsd = RsdHandshake::new(adapter.connect(rsd_port).await?).await?;

    println!("RSD advertises {} services", rsd.services.len());
    let mut names: Vec<&String> = rsd.services.keys().collect();
    names.sort();
    for n in names
        .iter()
        .filter(|n| n.contains("display") || n.contains("screen"))
    {
        println!("  * {n}");
    }

    let Some(service) = rsd.services.get("com.apple.coredevice.displayservice") else {
        println!("\ndisplayservice is NOT advertised: mirroring cannot work on this device.");
        return Ok(());
    };
    let stream = adapter.connect(service.port).await?;
    let inner = idevice::services::core_device::CoreDeviceServiceClient::new(stream).await?;
    let mut client =
        idevice::services::core_device::display_stream::DisplayServiceClient::new(inner);

    println!("\nmedia support info:");
    match client.get_media_support_info().await {
        Ok(v) => println!("  {v:?}"),
        Err(e) => println!("  error: {e}"),
    }
    println!("\nstream server status:");
    match client.get_media_stream_server_status().await {
        Ok(v) => println!("  {v:?}"),
        Err(e) => println!("  error: {e}"),
    }
    println!(
        "\n`supportedFeatures: 0` means the firmware offers no media stream at all — \
         that is a device/iOS limit, not a missing key."
    );
    Ok(())
}
