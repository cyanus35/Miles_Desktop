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

/// 글 파일 읽기. 메모장이 다른 형식(BOM, UTF-16, ANSI)으로 저장했어도 읽는다.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    Ok(decode_text(&std::fs::read(path)?))
}

fn decode_text(b: &[u8]) -> String {
    let utf16 = |b: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = b.chunks_exact(2).map(|c| unit([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match b {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        // UTF-8 이 아니면(ANSI) 한글 주석은 깨지지만 설정 이름과 값은 영문·숫자라 그대로 읽힌다
        _ => String::from_utf8_lossy(b).into_owned(),
    }
}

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
        Ok(Self::parse(&read_text(path)?))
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
    fn reads_other_encodings() {
        let text = "# 설정\nkey = \"AB12\"\nmax_fps = 30\n";
        let ok = |b: &[u8]| {
            let c = Config::parse(&decode_text(b));
            assert_eq!((c.str("key"), c.u32_or("max_fps", 0)), (Some("AB12"), 30));
        };
        ok(text.as_bytes());
        ok(&[&[0xEF, 0xBB, 0xBF], text.as_bytes()].concat());
        ok(&[vec![0xFF, 0xFE], text.encode_utf16().flat_map(u16::to_le_bytes).collect()].concat());
        ok(&[vec![0xFE, 0xFF], text.encode_utf16().flat_map(u16::to_be_bytes).collect()].concat());
        // "# 설정" 을 CP949 로 저장한 경우
        ok(&[b"# \xBC\xB3\xC1\xA4\n".as_slice(), b"key = \"AB12\"\nmax_fps = 30\n"].concat());
    }

    #[test]
    fn parses_values() {
        let c = Config::parse("# c\nhost = \"1.2.3.4:5\" # x\nfps=60 # comment\nclip = yes\n");
        assert_eq!(c.str("host"), Some("1.2.3.4:5"));
        assert_eq!(c.u32_or("fps", 0), 60);
        assert!(c.bool_or("clip", false));
        assert_eq!(c.u32_or("missing", 7), 7);
    }
}
