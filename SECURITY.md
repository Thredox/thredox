# Security Policy

## Supported Versions

Security fixes are applied to the latest release series on the default branch.

| Version | Supported |
| --- | --- |
| `0.1.x` (latest) | Yes |

## Reporting a Vulnerability

**Please do not open a public GitHub issue for security vulnerabilities.**

If you discover a security vulnerability (for example: packet framing/decompression DoS, modern forwarding bypass, rate-limit bypass, or WASM sandbox escape):

1. Use **GitHub Private Vulnerability Reporting** (`Security -> Advisories -> Report a vulnerability`) on the repository, or contact the repository maintainers privately.
2. Include a clear description, affected versions/commit, reproduction steps or minimal PoC, and potential impact.

We aim to acknowledge reports within 48 hours and coordinate a fix before public disclosure.

## Built-In Security Architecture

- **Memory Safety:** `#![forbid(unsafe_code)]` across all `crates/mc-*` crates eliminates memory corruption vulnerabilities by construction.
- **WASM Sandbox:** Plugins execute in `wasmi` with deterministic fuel metering (`2,000,000` instructions per hook) and strict path-jailed file I/O (`plugins/<plugin_id>/`, rejecting `..`, separators, symlinks, and files `> 256 KiB`).
- **Network Defenses:** Per-IP token-bucket rate limiting, concurrent connection caps, Slowloris handshake/login timeouts, decompression bomb caps (`max_decompressed_size`), and per-session packet/bandwidth sliding limiters.
