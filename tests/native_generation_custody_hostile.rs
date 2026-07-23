#![cfg(target_os = "linux")]

// This linked hostile product compiles the exact private owner modules used by
// the shipped broker and generation-supervisor executables.  Their cfg(test)
// probes therefore exercise production state, framing, polling, pidfd, ledger,
// and zombie-routing code rather than a parallel model.
#[path = "../src/broker_protocol.rs"]
mod broker_protocol;
#[path = "../src/bundle.rs"]
mod bundle;
#[path = "../src/external_broker.rs"]
mod external_broker;
#[path = "../src/generation_domain.rs"]
mod generation_domain;
#[path = "../src/generation_supervisor.rs"]
mod generation_supervisor;

#[test]
fn hostile_product_links_both_finite_generation_owners() {
    let broker_owner: fn() -> std::io::Result<()> = external_broker::run_from_inherited_control;
    let supervisor_owner: fn() -> std::io::Result<()> =
        generation_supervisor::run_from_inherited_control;
    assert_ne!(broker_owner as usize, supervisor_owner as usize);
}
