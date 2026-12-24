#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Antes de ponerse en marcha, una actualización comprueba así que funciona.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--version") {
        println!("TDownloader {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let result =
        tdownloader::Options::from_args(std::env::args_os().skip(1)).and_then(tdownloader::run);
    if let Err(e) = result {
        eprintln!("TDownloader: {e}");
        std::process::exit(1);
    }
}
