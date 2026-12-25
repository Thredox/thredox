use crate::error::ProxyError;
use mc_protocol::forwarding::{PlayerProfile, ProfileProperty};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MojangProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MojangResponse {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub properties: Vec<MojangProperty>,
}

/// HTTP client for Mojang Session Server authentication.
#[derive(Clone)]
pub struct MojangClient {
    client: reqwest::Client,
    base_url: String,
}

impl Default for MojangClient {
    fn default() -> Self {
        Self::new("https://sessionserver.mojang.com")
    }
}

impl MojangClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            base_url: base_url.into(),
        }
    }
}

fn percent_encode_rfc3986(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let is_unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if is_unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

impl MojangClient {
    /// Builds the Mojang `hasJoined` verification URL with RFC 3986 percent-encoded parameters.
    pub fn build_has_joined_url(
        &self,
        username: &str,
        server_hash: &str,
        client_ip: Option<&str>,
    ) -> String {
        let encoded_user = percent_encode_rfc3986(username);
        let encoded_hash = percent_encode_rfc3986(server_hash);
        let mut url = format!(
            "{}/session/minecraft/hasJoined?username={encoded_user}&serverId={encoded_hash}",
            self.base_url
        );
        if let Some(ip) = client_ip {
            let encoded_ip = percent_encode_rfc3986(ip);
            url.push_str(&format!("&ip={encoded_ip}"));
        }
        url
    }

    /// Verifies that a player joined via Mojang's `GET /session/minecraft/hasJoined` endpoint.
    pub async fn authenticate(
        &self,
        username: &str,
        server_hash: &str,
        client_ip: Option<&str>,
    ) -> Result<PlayerProfile, ProxyError> {
        let url = self.build_has_joined_url(username, server_hash, client_ip);

        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| ProxyError::MojangAuthFailed(e.to_string()))?;

        if resp.status() == reqwest::StatusCode::NO_CONTENT {
            return Err(ProxyError::MojangAuthFailed(
                "Player not authenticated with Mojang (204 No Content)".to_string(),
            ));
        }

        if !resp.status().is_success() {
            return Err(ProxyError::MojangAuthFailed(format!(
                "Mojang API returned HTTP {}",
                resp.status()
            )));
        }

        let mojang_resp: MojangResponse = resp
            .json()
            .await
            .map_err(|e| ProxyError::MojangAuthFailed(format!("Invalid Mojang JSON: {e}")))?;

        let properties = mojang_resp
            .properties
            .into_iter()
            .map(|p| ProfileProperty {
                name: p.name,
                value: p.value,
                signature: p.signature,
            })
            .collect();

        Ok(PlayerProfile {
            id: mojang_resp.id,
            name: mojang_resp.name,
            properties,
        })
    }
}
