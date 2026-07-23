fn main() {
    if let Err(fault) = libpglite_native::run_worker_from_inherited_transport() {
        eprintln!("libpglite native worker failed closed: {fault}");
        std::process::exit(125);
    }
}
