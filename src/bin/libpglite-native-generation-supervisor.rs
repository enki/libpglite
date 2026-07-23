#![cfg(unix)]

#[path = "../broker_protocol.rs"]
mod broker_protocol;
#[path = "../bundle.rs"]
mod bundle;
#[path = "../generation_domain.rs"]
mod generation_domain;
#[path = "../generation_supervisor.rs"]
mod generation_supervisor;

fn main() {
    if let Err(fault) = generation_supervisor::run_from_inherited_control() {
        eprintln!("libpglite native generation supervisor failed closed: {fault}");
        std::process::exit(125);
    }
}
