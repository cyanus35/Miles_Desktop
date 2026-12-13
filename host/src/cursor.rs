//! 커서 모양 캐시: 같은 모양을 반복 전송하지 않도록 해시 → id.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::types::CursorImage;
use miles_common::proto::HostMsg;

#[derive(Default)]
pub struct CursorCache {
    ids: HashMap<u64, u32>,
    next_id: u32,
    current: Option<u32>,
}

impl CursorCache {
    /// 새 모양을 받아 클라이언트에 보낼 메시지를 반환 (변화가 없으면 None).
    pub fn update(&mut self, img: &CursorImage) -> Option<Vec<u8>> {
        let mut hasher = DefaultHasher::new();
        (img.width, img.height, img.hot_x, img.hot_y).hash(&mut hasher);
        img.rgba.hash(&mut hasher);
        let key = hasher.finish();
        if let Some(&id) = self.ids.get(&key) {
            if self.current == Some(id) {
                return None;
            }
            self.current = Some(id);
            return Some(HostMsg::CursorSet { id }.encode());
        }
        // 모양이 끝없이 바뀌는 커서(그림 앱의 붓 크기 등)로 표가 계속 커지지 않도록.
        // id 는 계속 늘어나므로, 클라이언트는 최근 CACHE_LIMIT 개만 남겨 두면 된다
        if self.ids.len() >= miles_common::CURSOR_CACHE_LIMIT as usize {
            self.ids.clear();
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.ids.insert(key, id);
        self.current = Some(id);
        Some(
            HostMsg::CursorShape {
                id,
                width: img.width as u16,
                height: img.height as u16,
                hot_x: img.hot_x as u16,
                hot_y: img.hot_y as u16,
                rgba: img.rgba.clone(),
            }
            .encode(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(n: u8) -> CursorImage {
        CursorImage { width: 1, height: 1, hot_x: 0, hot_y: 0, rgba: vec![n, n, n, 255] }
    }

    #[test]
    fn cache_is_bounded_and_ids_keep_growing() {
        let mut c = CursorCache::default();
        let mut last = 0;
        for i in 0..1000u32 {
            let shape = CursorImage { rgba: i.to_le_bytes().to_vec(), ..img(0) };
            assert!(c.update(&shape).is_some());
            let id = c.current.unwrap();
            assert!(id > last, "id 는 계속 늘어나야 함");
            last = id;
            assert!(c.ids.len() <= miles_common::CURSOR_CACHE_LIMIT as usize);
        }
        // 같은 모양을 다시 보내면 메시지 없음
        let same = CursorImage { rgba: 999u32.to_le_bytes().to_vec(), ..img(0) };
        assert!(c.update(&same).is_none());
    }
}
