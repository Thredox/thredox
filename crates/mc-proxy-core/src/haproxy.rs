use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::io::{AsyncRead, AsyncReadExt};

const V2_SIGNATURE: &[u8; 12] = &[
    0x0D, 0x0A, 0x0D, 0x0A, 0x00, 0x0D, 0x0A, 0x51, 0x55, 0x49, 0x54, 0x0A,
];

/// Parses a HAProxy PROXY protocol v1 text header (e.g. `PROXY TCP4 198.51.100.1 192.0.2.1 56324 25565\r\n`).
pub fn parse_haproxy_v1(line: &str) -> Option<SocketAddr> {
    let line = line.trim_end_matches("\r\n").trim_end_matches('\n');
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 6 || parts[0] != "PROXY" {
        return None;
    }

    let src_ip: IpAddr = parts[2].parse().ok()?;
    let src_port: u16 = parts[4].parse().ok()?;
    Some(SocketAddr::new(src_ip, src_port))
}

/// Parses a HAProxy PROXY protocol v2 binary header buffer.
pub fn parse_haproxy_v2(bytes: &[u8]) -> Option<(SocketAddr, usize)> {
    if bytes.len() < 16 || &bytes[..12] != V2_SIGNATURE {
        return None;
    }

    let ver_cmd = bytes[12];
    if (ver_cmd >> 4) != 2 {
        return None; // Not v2
    }

    let fam_proto = bytes[13];
    let len = u16::from_be_bytes([bytes[14], bytes[15]]) as usize;
    let total_len = 16 + len;
    if bytes.len() < total_len {
        return None;
    }

    let addr_payload = &bytes[16..total_len];
    match fam_proto {
        0x11 => {
            // TCP over IPv4: 4 bytes src, 4 bytes dst, 2 bytes src_port, 2 bytes dst_port (12 bytes)
            if addr_payload.len() < 12 {
                return None;
            }
            let src_ip = Ipv4Addr::new(
                addr_payload[0],
                addr_payload[1],
                addr_payload[2],
                addr_payload[3],
            );
            let src_port = u16::from_be_bytes([addr_payload[8], addr_payload[9]]);
            Some((SocketAddr::new(IpAddr::V4(src_ip), src_port), total_len))
        }
        0x21 => {
            // TCP over IPv6: 16 bytes src, 16 bytes dst, 2 bytes src_port, 2 bytes dst_port (36 bytes)
            if addr_payload.len() < 36 {
                return None;
            }
            let mut src_bytes = [0u8; 16];
            src_bytes.copy_from_slice(&addr_payload[0..16]);
            let src_ip = Ipv6Addr::from(src_bytes);
            let src_port = u16::from_be_bytes([addr_payload[32], addr_payload[33]]);
            Some((SocketAddr::new(IpAddr::V6(src_ip), src_port), total_len))
        }
        _ => None,
    }
}

/// Returns `true` when `trusted_cidrs` is empty (open compatibility mode)
/// or when `peer_ip` falls within at least one configured CIDR range.
pub fn is_trusted_haproxy_peer(peer_ip: IpAddr, trusted_cidrs: &[String]) -> bool {
    if trusted_cidrs.is_empty() {
        return true;
    }
    trusted_cidrs
        .iter()
        .filter_map(|raw| mc_config::IpCidr::parse(raw).ok())
        .any(|cidr| cidr.contains(peer_ip))
}

/// Validates peer authorization against `trusted_cidrs` before reading an HAProxy header.
pub async fn read_haproxy_header_for_peer<S: AsyncRead + Unpin>(
    stream: &mut S,
    peer_ip: IpAddr,
    trusted_cidrs: &[String],
) -> io::Result<Option<SocketAddr>> {
    if !is_trusted_haproxy_peer(peer_ip, trusted_cidrs) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("Untrusted HAProxy peer IP: {peer_ip}"),
        ));
    }
    read_haproxy_header(stream).await
}

/// Asynchronously reads and decodes HAProxy PROXY header (v1 or v2) from incoming TCP stream.
/// Returns `Ok(Some(addr))` when a source address is decoded, `Ok(None)` for valid non-proxied
/// headers (`PROXY UNKNOWN` / v2 `LOCAL`), and `Err` on EOF or malformed/untrusted headers.
pub async fn read_haproxy_header<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> io::Result<Option<SocketAddr>> {
    // Every valid HAProxy v1 ("PROXY UNKNOWN\r\n", >= 15 bytes) and v2 (16 bytes + payload)
    // header is at least 15 bytes, so reading the 12-byte prefix safely handles TCP fragmentation
    // without over-reading into the subsequent Minecraft Handshake packet.
    let mut prefix = [0u8; 12];
    let mut read_len = 0usize;
    while read_len < 12 {
        let n = stream.read(&mut prefix[read_len..]).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "EOF while reading HAProxy header prefix",
            ));
        }
        read_len += n;
        let check_len = read_len.min(6);
        let matches_v2 = prefix[..read_len] == V2_SIGNATURE[..read_len];
        let matches_v1 = prefix[..check_len] == b"PROXY "[..check_len];
        if !matches_v2 && !matches_v1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid HAProxy header signature",
            ));
        }
    }

    if &prefix == V2_SIGNATURE {
        let mut header_tail = [0u8; 4];
        stream.read_exact(&mut header_tail).await?;
        if (header_tail[0] >> 4) != 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported HAProxy v2 protocol version",
            ));
        }
        let len = u16::from_be_bytes([header_tail[2], header_tail[3]]) as usize;
        let mut rem_buf = vec![0u8; len];
        stream.read_exact(&mut rem_buf).await?;

        if (header_tail[0] & 0x0F) == 0 {
            return Ok(None);
        }

        let mut full = Vec::with_capacity(16 + len);
        full.extend_from_slice(&prefix);
        full.extend_from_slice(&header_tail);
        full.extend_from_slice(&rem_buf);

        return parse_haproxy_v2(&full)
            .map(|(addr, _)| Some(addr))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Malformed HAProxy v2 header")
            });
    } else if prefix.starts_with(b"PROXY ") {
        // v1 text line ending in \r\n: read byte-by-byte from byte 12 to avoid consuming Minecraft bytes
        let mut line_bytes = prefix.to_vec();
        while !line_bytes.contains(&b'\n') && line_bytes.len() < 107 {
            let mut b = [0u8; 1];
            if stream.read(&mut b).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF while reading HAProxy v1 header",
                ));
            }
            line_bytes.push(b[0]);
        }
        if !line_bytes.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unterminated HAProxy v1 header",
            ));
        }
        let s = String::from_utf8_lossy(&line_bytes);
        if let Some(addr) = parse_haproxy_v1(&s) {
            return Ok(Some(addr));
        }
        let trimmed = s.trim_end_matches("\r\n").trim_end_matches('\n');
        if trimmed == "PROXY UNKNOWN" || trimmed.starts_with("PROXY UNKNOWN ") {
            return Ok(None);
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Malformed HAProxy v1 header",
        ));
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Unrecognized HAProxy header",
    ))
}
