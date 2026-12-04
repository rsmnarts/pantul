fn main() {
    let udid = std::env::args().nth(1).expect("usage: shot <udid>");
    for i in 0..3 {
        let t = std::time::Instant::now();
        match pantul_ios::pasteboard::screenshot_png(&udid) {
            Ok(png) => println!("shot {i}: {} bytes in {:?}", png.len(), t.elapsed()),
            Err(e) => {
                println!("shot {i} failed in {:?}: {e}", t.elapsed());
                break;
            }
        }
    }
}
