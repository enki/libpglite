#![cfg(unix)]

#[path = "../broker_protocol.rs"]
mod broker_protocol;
#[path = "../bundle.rs"]
mod bundle;
#[path = "../external_broker.rs"]
mod external_broker;
#[path = "../generation_domain.rs"]
mod generation_domain;

fn main() {
    if let Err(fault) = external_broker::run_from_inherited_control() {
        eprintln!("libpglite native broker failed closed: {fault}");
        std::process::exit(125);
    }
}
