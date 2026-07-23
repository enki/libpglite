#[cfg(target_os = "linux")]
#[path = "../broker_protocol.rs"]
mod broker_protocol;
#[cfg(target_os = "linux")]
#[path = "../bundle.rs"]
mod bundle;
#[cfg(target_os = "linux")]
#[path = "../generation_domain.rs"]
mod generation_domain;
#[cfg(target_os = "linux")]
#[path = "../generation_supervisor.rs"]
mod generation_supervisor;

#[cfg(target_os = "linux")]
fn main() {
    if let Err(fault) = generation_supervisor::run_from_inherited_control() {
        eprintln!("libpglite native generation supervisor failed closed: {fault}");
        std::process::exit(125);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("libpglite native admission containment unavailable");
    std::process::exit(125);
}
