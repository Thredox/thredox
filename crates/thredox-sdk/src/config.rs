use crate::ffi;

/// Reads a UTF-8 config/data file inside the plugin's sandboxed `plugins/<plugin_id>/` directory.
pub fn read_file(filename: &str) -> Option<String> {
    let bytes = ffi::host_config_read(filename)?;
    String::from_utf8(bytes).ok()
}

/// Writes a UTF-8 config/data file inside the plugin's sandboxed `plugins/<plugin_id>/` directory.
pub fn write_file(filename: &str, content: &str) -> bool {
    ffi::host_config_write(filename, content.as_bytes())
}

/// Reads raw bytes from a file inside the plugin's sandboxed `plugins/<plugin_id>/` directory.
pub fn read_bytes(filename: &str) -> Option<Vec<u8>> {
    ffi::host_config_read(filename)
}

/// Writes raw bytes to a file inside the plugin's sandboxed `plugins/<plugin_id>/` directory.
pub fn write_bytes(filename: &str, content: &[u8]) -> bool {
    ffi::host_config_write(filename, content)
}

/// Simple `key=value` configuration helper supporting comments (`#`) and repeated keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyValueConfig {
    entries: Vec<(String, String)>,
}

impl KeyValueConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse(content: &str) -> Self {
        let mut entries = Vec::new();
        let clean_content = content.trim_start_matches('\u{FEFF}');
        for raw_line in clean_content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim();
                if !key.is_empty() {
                    entries.push((key.to_string(), val.to_string()));
                }
            }
        }
        Self { entries }
    }

    pub fn read_or_create(filename: &str, default_content: &str) -> Self {
        if let Some(existing) = read_file(filename) {
            return Self::parse(&existing);
        }
        let _ = write_file(filename, default_content);
        Self::parse(default_content)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn get_all(&self, key: &str) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn set(&mut self, key: &str, value: &str) {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(k, _)| k == key) {
            *existing = value.to_string();
        } else {
            self.entries.push((key.to_string(), value.to_string()));
        }
    }

    pub fn push(&mut self, key: &str, value: &str) {
        self.entries.push((key.to_string(), value.to_string()));
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for (k, v) in &self.entries {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        out
    }

    pub fn save(&self, filename: &str) -> bool {
        write_file(filename, &self.serialize())
    }
}

#[cfg(test)]
mod tests {
    use super::KeyValueConfig;

    #[test]
    fn test_key_value_config_strips_utf8_bom() {
        let raw =
            "\u{FEFF}interval_ms=200\r\nmessage=§b[Announcement] §fServer is online\r\nprefix=ok\n";
        let parsed = KeyValueConfig::parse(raw);
        assert_eq!(parsed.get("interval_ms"), Some("200"));
        assert_eq!(
            parsed.get("message"),
            Some("§b[Announcement] §fServer is online")
        );
        assert_eq!(parsed.get("prefix"), Some("ok"));
        assert_eq!(parsed.get("\u{FEFF}interval_ms"), None);
    }
}
