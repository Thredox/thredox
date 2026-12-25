use crate::command::CommandRegistry;
use crate::i18n::I18nCatalog;
use crate::registry::SessionRegistry;
use crate::router::{evacuate_removed_servers_i18n, Router};
use mc_config::{ConfigError, ConfigManager, ProxyConfig};
use mc_security::IpRateLimiter;
use std::path::Path;
use std::sync::Arc;

/// Reloads `proxy.toml` (and `server-icon.png`), updates runtime subsystems, and evacuates removed servers.
pub fn reload_and_sync_proxy_state(
    cm: &ConfigManager,
    base_dir: &Path,
    router: &Router,
    registry: &SessionRegistry,
    command_registry: &CommandRegistry,
    rate_limiter: &IpRateLimiter,
    i18n: &I18nCatalog,
) -> Result<Arc<ProxyConfig>, ConfigError> {
    let new_cfg = crate::server::reload_config_with_icon(cm, base_dir)?;
    apply_reloaded_config_to_runtime(
        &new_cfg,
        router,
        registry,
        command_registry,
        rate_limiter,
        i18n,
    );
    Ok(new_cfg)
}

/// Applies a reloaded `ProxyConfig` snapshot across i18n, rate limiting, commands, and routing.
pub fn apply_reloaded_config_to_runtime(
    new_cfg: &ProxyConfig,
    router: &Router,
    registry: &SessionRegistry,
    command_registry: &CommandRegistry,
    rate_limiter: &IpRateLimiter,
    i18n: &I18nCatalog,
) {
    i18n.reload();
    rate_limiter.update_limits(
        new_cfg.security.rate_limit_per_second,
        new_cfg.security.rate_limit_burst,
    );
    command_registry.sync_with_config(new_cfg);
    let removed = router.sync_with_config();
    evacuate_removed_servers_i18n(&removed, router, registry, Some(i18n));
}
