#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let result =
        tdownloader::Options::from_args(std::env::args_os().skip(1)).and_then(tdownloader::run);
    if let Err(e) = result {
        eprintln!("TDownloader: {e}");
        std::process::exit(1);
    }
}
