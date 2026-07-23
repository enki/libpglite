use libpglite::PgliteConfig;
use libpglite::plugin_abi::{LIBPGLITE_PLUGIN_ABI_V3_SYMBOLS, LIBPGLITE_PLUGIN_ABI_VERSION};

#[test]
fn config_defaults_match_postgres_convention() {
    let config = PgliteConfig::new("test-host", "./pgdata");

    assert_eq!(config.host_id, "test-host");
    assert_eq!(config.user, "postgres");
    assert_eq!(config.database, "postgres");
    assert_eq!(config.data_dir.to_string_lossy(), "./pgdata");
    config.validate().expect("default config is valid");
}

#[test]
fn config_rejects_empty_authority_fields() {
    let mut config = PgliteConfig::new(" ", "./pgdata");
    assert!(config.validate().is_err());

    config.host_id = "test-host".to_string();
    config.user.clear();
    assert!(config.validate().is_err());

    config.user = "postgres".to_string();
    config.database.clear();
    assert!(config.validate().is_err());
}

#[test]
fn plugin_abi_v3_inventory_has_only_consuming_session_operations() {
    assert_eq!(LIBPGLITE_PLUGIN_ABI_VERSION, 3);
    let symbols: Vec<_> = LIBPGLITE_PLUGIN_ABI_V3_SYMBOLS.lines().collect();
    assert_eq!(symbols.len(), 6);
    assert!(symbols.iter().all(|symbol| !symbol.contains("buffer")
        && !symbol.contains("status")
        && !symbol.contains("destroy")
        && !symbol.contains("shutdown")
        && !symbol.contains("output")));
}
