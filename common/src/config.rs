//! `key = value` 형식의 아주 작은 설정 파서.
//!
//! ```text
//! # 주석
//! host = "100.64.0.1:47800"
//! max_fps = 60
//! clipboard = true
//! ```

use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct Config {
    map: HashMap<String, String>,
}

impl Config {
    pub fn parse(text: &str) -> Self {
        let mut map = HashMap::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let key = k.trim().to_ascii_lowercase();
            let mut val = v.trim();
            if let Some(stripped) = val.strip_prefix('"') {
                // 따옴표 문자열: 닫는 따옴표까지
                val = match stripped.find('"') {
                    Some(end) => &stripped[..end],
                    None => stripped,
                };
            } else if let Some(idx) = val.find(" #") {
                val = val[..idx].trim();
            }
            map.insert(key, val.to_string());
        }
        Config { map }
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        // UTF-8 BOM 제거 (메모장으로 저장한 경우)
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        Ok(Self::parse(text))
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.map.get(key).map(|s| s.as_str()).filter(|s| !s.is_empty())
    }

    pub fn string_or(&self, key: &str, default: &str) -> String {
        self.str(key).unwrap_or(default).to_string()
    }

    pub fn u32_or(&self, key: &str, default: u32) -> u32 {
        self.str(key).and_then(|s| s.parse().ok()).unwrap_or(default)
    }

    pub fn f64_or(&self, key: &str, default: f64) -> f64 {
        self.str(key).and_then(|s| s.parse().ok()).unwrap_or(default)
    }

    pub fn bool_or(&self, key: &str, default: bool) -> bool {
        match self.str(key).map(|s| s.to_ascii_lowercase()) {
            Some(s) if matches!(s.as_str(), "true" | "yes" | "on" | "1") => true,
            Some(s) if matches!(s.as_str(), "false" | "no" | "off" | "0") => false,
            _ => default,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_values() {
        let c = Config::parse("# c\nhost = \"1.2.3.4:5\" # x\nfps=60 # comment\nclip = yes\n");
        assert_eq!(c.str("host"), Some("1.2.3.4:5"));
        assert_eq!(c.u32_or("fps", 0), 60);
        assert!(c.bool_or("clip", false));
        assert_eq!(c.u32_or("missing", 7), 7);
    }
}
