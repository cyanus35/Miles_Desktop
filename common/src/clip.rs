//! 글(텍스트) 클립보드 동기화: 언제 무엇을 보내고 넣을지 정한다 (호스트·클라이언트, Windows·macOS 공용).
//!
//! 실제 클립보드 읽기와 쓰기는 [`Clipboard`] 를 구현한 쪽이 한다.

use std::time::{Duration, Instant};

use crate::proto::MAX_CLIPBOARD_BYTES;

/// 다른 프로그램이 클립보드를 놓아 주지 않으면 받은 글 넣기를 포기하는 시간
const GIVE_UP: Duration = Duration::from_secs(5);
/// 받은 글을 넣은 뒤 이 시간 안에 같은 글로 또 바뀌면, 사용자가 복사한 것이 아니라
/// 클립보드 관리 프로그램이 다시 넣은 것으로 본다 (양쪽이 같은 글을 끝없이 주고받지 않도록)
const ECHO: Duration = Duration::from_secs(2);

/// 클립보드에서 읽은 것
pub enum Clip {
    Text(String),
    /// 글이 아님 (그림, 파일, 비어 있음)
    Other,
    /// 다른 프로그램이 쓰는 중이라 읽지 못함
    Busy,
}

/// 이 컴퓨터의 클립보드
pub trait Clipboard {
    /// 내용이 바뀔 때마다 달라지는 번호
    fn seq(&mut self) -> i64;
    fn read(&mut self) -> Clip;
    /// 글을 넣는다. 지금 넣을 수 없으면 false
    fn write(&mut self, text: &str) -> bool;
}

#[derive(Default)]
pub struct ClipSync {
    /// 마지막으로 확인한 변경 번호. None = 아직 확인하지 않음
    seq: Option<i64>,
    /// 그때 이 컴퓨터의 클립보드에 있던 글 (글이 아니었으면 None)
    text: Option<String>,
    /// 그 글이 상대에게 받아 넣은 것이면 넣은 시각
    set_at: Option<Instant>,
    /// 받았지만 아직 넣지 못한 글과 받은 시각
    pending: Option<(String, Instant)>,
    /// 바뀐 것을 알지만 다른 프로그램이 쓰는 중이라 읽지 못했음
    busy: bool,
}

impl ClipSync {
    /// 지금 들어 있는 내용은 이미 아는 것으로 치고 시작한다 (다음에 바뀔 때부터 보낸다)
    pub fn from_now(c: &mut impl Clipboard) -> ClipSync {
        ClipSync { seq: Some(c.seq()), ..Default::default() }
    }

    /// 상대가 보낸 글을 받았다. 넣는 일은 [`apply`](Self::apply) 가 한다
    pub fn receive(&mut self, text: String, now: Instant) {
        self.pending = Some((text, now));
    }

    /// 다른 프로그램 때문에 끝내지 못한 일이 있어 곧 다시 불러야 하는지
    pub fn unfinished(&self) -> bool {
        self.busy || self.pending.is_some()
    }

    /// 이 컴퓨터에서 클립보드가 바뀌었는지
    pub fn changed(&self, c: &mut impl Clipboard) -> bool {
        self.seq != Some(c.seq())
    }

    /// 받은 글이 있으면 이 컴퓨터의 클립보드에 넣는다
    pub fn apply(&mut self, c: &mut impl Clipboard, now: Instant) {
        let Some((text, since)) = self.pending.take() else { return };
        if self.text.as_deref() == Some(text.as_str()) && !self.changed(c) {
            return; // 이미 같은 글이 들어 있다
        }
        if c.write(&text) {
            self.seq = Some(c.seq());
            self.text = Some(text);
            self.set_at = Some(now);
            self.busy = false;
        } else if now.saturating_duration_since(since) < GIVE_UP {
            self.pending = Some((text, since));
        }
    }

    /// 이 컴퓨터에서 새로 복사한 글이 있으면 돌려준다 (상대에게 보낼 글)
    pub fn poll(&mut self, c: &mut impl Clipboard, now: Instant) -> Option<String> {
        self.busy = false;
        let seq = c.seq();
        if self.seq == Some(seq) {
            return None;
        }
        let text = match c.read() {
            Clip::Busy => {
                self.busy = true;
                return None;
            }
            Clip::Text(t) if !t.is_empty() && t.len() <= MAX_CLIPBOARD_BYTES => Some(t),
            _ => None,
        };
        self.seq = Some(seq);
        if text.is_some() && self.text == text && self.set_at.is_some_and(|t| now.saturating_duration_since(t) < ECHO) {
            return None;
        }
        self.set_at = None;
        self.text = text;
        self.text.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시험용 클립보드
    #[derive(Default)]
    struct Fake {
        seq: i64,
        text: Option<String>,
        busy: bool,
        writes: u32,
    }

    impl Fake {
        /// 사용자가 복사했다. None = 그림
        fn copy(&mut self, text: Option<&str>) {
            self.seq += 1;
            self.text = text.map(String::from);
        }
    }

    impl Clipboard for Fake {
        fn seq(&mut self) -> i64 {
            self.seq
        }
        fn read(&mut self) -> Clip {
            match &self.text {
                _ if self.busy => Clip::Busy,
                Some(t) => Clip::Text(t.clone()),
                None => Clip::Other,
            }
        }
        fn write(&mut self, text: &str) -> bool {
            if !self.busy {
                self.copy(Some(text));
                self.writes += 1;
            }
            !self.busy
        }
    }

    fn after(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn sends_what_is_copied_here() {
        let t = Instant::now();
        let mut c = Fake::default();
        c.copy(Some("before"));
        let mut s = ClipSync::from_now(&mut c);
        assert_eq!(s.poll(&mut c, t), None); // 시작할 때 있던 것은 보내지 않는다
        c.copy(Some("a"));
        assert_eq!(s.poll(&mut c, t).as_deref(), Some("a"));
        assert_eq!(s.poll(&mut c, t), None);
        // 같은 글이라도 다시 복사하면 보낸다 (상대 쪽은 그사이 바뀌었을 수 있다)
        c.copy(Some("a"));
        assert_eq!(s.poll(&mut c, t).as_deref(), Some("a"));
        // 처음부터 확인하는 쪽은 있던 것도 보낸다
        assert_eq!(ClipSync::default().poll(&mut c, t).as_deref(), Some("a"));
    }

    #[test]
    fn puts_received_text_in_place() {
        let t = Instant::now();
        let mut c = Fake::default();
        let mut s = ClipSync::from_now(&mut c);
        s.receive("x".into(), t);
        s.apply(&mut c, t);
        assert_eq!(c.text.as_deref(), Some("x"));
        assert_eq!(s.poll(&mut c, t), None); // 받은 글을 되돌려 보내지 않는다
        // 그대로 있으면 다시 넣지 않는다
        s.receive("x".into(), t);
        s.apply(&mut c, t);
        assert_eq!(c.writes, 1);
        // 그림을 복사한 뒤 같은 글을 다시 받으면 넣는다 (확인 전이어도, 확인한 뒤여도)
        c.copy(None);
        s.receive("x".into(), t);
        s.apply(&mut c, t);
        assert_eq!((c.writes, c.text.as_deref()), (2, Some("x")));
        c.copy(None);
        assert_eq!(s.poll(&mut c, t), None);
        s.receive("x".into(), t);
        s.apply(&mut c, t);
        assert_eq!((c.writes, c.text.as_deref()), (3, Some("x")));
    }

    #[test]
    fn clipboard_managers_do_not_start_a_loop() {
        let t = Instant::now();
        let mut c = Fake::default();
        let mut s = ClipSync::from_now(&mut c);
        s.receive("x".into(), t);
        s.apply(&mut c, t);
        c.copy(Some("x")); // 관리 프로그램이 바로 다시 넣음
        assert_eq!(s.poll(&mut c, after(t, 100)), None);
        c.copy(Some("x")); // 한참 뒤에 사용자가 복사함
        assert_eq!(s.poll(&mut c, after(t, 5000)).as_deref(), Some("x"));
        // 받은 글과 다른 글은 바로 다시 복사해도 보낸다
        s.receive("y".into(), after(t, 6000));
        s.apply(&mut c, after(t, 6000));
        for _ in 0..2 {
            c.copy(Some("z"));
            assert_eq!(s.poll(&mut c, after(t, 6100)).as_deref(), Some("z"));
        }
    }

    #[test]
    fn tries_again_while_another_program_holds_the_clipboard() {
        let t = Instant::now();
        let mut c = Fake::default();
        let mut s = ClipSync::from_now(&mut c);
        c.copy(Some("a"));
        c.busy = true;
        assert_eq!(s.poll(&mut c, t), None);
        assert!(s.unfinished());
        c.busy = false;
        assert_eq!(s.poll(&mut c, t).as_deref(), Some("a"));
        assert!(!s.unfinished());

        c.busy = true;
        s.receive("b".into(), t);
        s.apply(&mut c, t);
        assert!(s.unfinished());
        c.busy = false;
        s.apply(&mut c, after(t, 150));
        assert_eq!(c.text.as_deref(), Some("b"));
        assert!(!s.unfinished());

        // 끝내 넣을 수 없으면 포기한다
        c.busy = true;
        s.receive("c".into(), t);
        s.apply(&mut c, after(t, 6000));
        assert!(!s.unfinished());
    }

    #[test]
    fn ignores_empty_and_huge_text() {
        let t = Instant::now();
        let mut c = Fake::default();
        let mut s = ClipSync::from_now(&mut c);
        c.copy(Some(""));
        assert_eq!(s.poll(&mut c, t), None);
        c.copy(Some(&"x".repeat(MAX_CLIPBOARD_BYTES + 1)));
        assert_eq!(s.poll(&mut c, t), None);
        assert!(!s.unfinished());
    }
}
