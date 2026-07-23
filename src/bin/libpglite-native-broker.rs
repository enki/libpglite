#[cfg(target_os = "linux")]
#[path = "../broker_protocol.rs"]
mod broker_protocol;
#[cfg(target_os = "linux")]
#[path = "../bundle.rs"]
mod bundle;
#[cfg(target_os = "linux")]
#[path = "../external_broker.rs"]
mod external_broker;
#[cfg(target_os = "linux")]
#[path = "../generation_domain.rs"]
mod generation_domain;

#[cfg(target_os = "linux")]
fn main() {
    if let Err(fault) = external_broker::run_from_inherited_control() {
        eprintln!("libpglite native broker failed closed: {fault}");
        std::process::exit(125);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("libpglite native admission containment unavailable");
    std::process::exit(125);
}
