/// Returns the clean, production-ready, annotated default `proxy.toml` template.
pub fn default_proxy_toml_template() -> &'static str {
    r#"# ==============================================================================
# Thredox Proxy Configuration (proxy.toml)
# Minecraft reverse proxy written in Rust (1.7.2 - 26.3)
# ==============================================================================

# Thredox version this file was generated for.
config-version = "0.1.1"

# Address and port to listen on for incoming Minecraft connections.
# In Docker / Pterodactyl environments, SERVER_PORT or THREDOX_PORT overrides this automatically.
bind = "0.0.0.0:25565"

# Server List Ping MOTD displayed to clients (supports MiniMessage tags and legacy formatting).
motd = "<#09add3>A Thredox Server"

# Maximum player count displayed in the Server List Ping response.
show-max-players = 500

# Authenticate connecting players against Mojang session servers (true/false).
online-mode = true

# Enforce Mojang player public-key signature validation for 1.19 - 1.19.2 logins.
force-key-authentication = true

# Reject players whose client ISP/AS differs from Mojang's session verification record.
prevent-client-proxy-connections = false

# How player identity is forwarded to backend servers:
# - "none":        No forwarding (backends see proxy address and offline UUIDs).
# - "legacy":      BungeeCord-compatible handshake forwarding (1.12 and older).
# - "bungeeguard": BungeeGuard token forwarding for shared environments.
# - "modern":      HMAC-SHA256 modern forwarding (1.13 and newer).
player-info-forwarding-mode = "none"

# File containing the shared forwarding secret (auto-generated with 32 random bytes if missing).
forwarding-secret-file = "forwarding.secret"

# Advertise Forge mod loader support in Server List Ping responses.
announce-forge = false

# Disconnect an existing session if the same account logs in from another connection.
kick-existing-players = false

# Forward status ping metadata from backend servers:
# "DISABLED", "MODS", "DESCRIPTION", "ALL" (or "VERSION", "PLAYERS", "FAVICON").
ping-passthrough = "DISABLED"

# Include a sample of online player names in the Server List Ping hover tooltip.
sample-players-in-ping = false

# Record player IP addresses in connection and disconnect log messages.
enable-player-address-logging = true

# Default localization file stem in lang/ used for console output and fallback messages.
default-language = "en_us"

# Automatically select each player's lang/<locale>.toml based on their client language setting.
use-client-locale = true

[servers]
# Configure your backend servers here. Format: name = "host:port"
# For restricted servers, either list them in 'restricted' below or use:
# staff = { address = "127.0.0.1:25570", restricted = true }
lobby = "127.0.0.1:25566"
survival = "127.0.0.1:25567"

# Priority order in which servers are tried on login or unexpected backend disconnect.
try = [
  "lobby",
]

# Optional list of server names requiring 'thredox.server.<name>' permission.
restricted = []

[forced-hosts]
# Domain-to-server routing overrides (virtual host -> ordered server list).
"lobby.example.com" = [
  "lobby",
]

[advanced]
# Minimum packet size in bytes before Zlib compression is applied (-1 disables compression).
compression-threshold = 256

# Zlib compression level (0-9). Use -1 for the balanced default level of 6.
compression-level = -1

# Minimum delay in milliseconds between login attempts from the same IP (0 disables).
login-ratelimit = 3000

# Backend TCP dial timeout in milliseconds.
connection-timeout = 5000

# Idle read timeout for active sessions in milliseconds.
read-timeout = 30000

# Parse HAProxy PROXY protocol (v1/v2) headers on incoming connections.
haproxy-protocol = false

# Optional CIDR allowlist of proxies permitted to send HAProxy headers (empty = allow all).
haproxy-trusted-proxies = []

# Enable Linux TCP Fast Open on the listener socket (ignored on unsupported hosts).
tcp-fast-open = false

# Handle BungeeCord plugin messaging channel compatibility (bungeecord:main).
bungee-plugin-message-channel = true

# Log every incoming Server List Ping request.
show-ping-requests = false

# Automatically move players to fallback servers on unexpected backend disconnect.
failover-on-unexpected-server-disconnect = true

# Send proxy command definitions to 1.13+ clients.
announce-proxy-commands = true

# Log every proxy command execution at info level.
log-command-executions = false

# Log player joins, switches, and disconnects.
log-player-connections = true

# Allow 1.20.5+ clients arriving via external proxy Transfer packets.
accepts-transfers = false

# Enable SO_REUSEPORT on Unix listeners.
enable-reuse-port = false

# Cooldown between player commands in milliseconds (0 disables).
command-rate-limit = 50

# Forward rate-limited proxy commands to the backend instead of dropping them.
forward-commands-if-rate-limited = true

# Kick players after this many consecutive rate-limited commands (0 disables kick).
kick-after-rate-limited-commands = 0

# Cooldown between player tab-complete requests in milliseconds (0 disables).
tab-complete-rate-limit = 10

# Kick players after this many consecutive rate-limited tab-complete requests (0 disables kick).
kick-after-rate-limited-tab-completes = 0

# 1.20.2+ server switch mode: "strict" (Vanilla reconfiguration) or "in_play".
configuration-switch-mode = "strict"

# Load-balancing strategy across multiple try servers: "round-robin" or "least-connections".
load-balancing = "round-robin"

# Fall back to the next healthy server in try when the primary backend fails.
fallback-enabled = true

# Signed 1.19.3+ chat cancellation policy: "acknowledge" or "disconnect".
signed-chat-policy = "acknowledge"

[query]
# Enable the GameSpy 4 (GS4) UDP query listener.
enabled = false

# UDP port for GS4 query responses.
port = 25577

# Map name reported in query responses.
map = "Thredox"

# Include loaded plugins in query responses.
show-plugins = false

# ==============================================================================
# Optional Thredox Operations & Extensions
# Optional [security], [packet-limiter], and [commands.aliases] blocks also
# accept kebab-case overrides and use safe production defaults when omitted.
# ==============================================================================

[logging]
level = "info"
directory = "logs"
max-file-size-mb = 20
max-archived-files = 30
compress-archives = true

[metrics]
enabled = true
bind = "0.0.0.0:9090"

[permissions]
admin-users = []
default-permissions = [
  "thredox.command.server",
  "thredox.command.glist",
  "thredox.command.info",
]

[plugins]
directory = "plugins"
"#
}
