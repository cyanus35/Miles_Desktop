//! 호스트 ↔ 클라이언트 메시지.
//!
//! 모든 메시지는 `[태그 1바이트][필드...]` 형태의 리틀엔디언 바이너리다.
//! (암호화 채널이 메시지 경계를 보존하므로 길이 필드는 채널 계층에서 처리)

/// 마우스 버튼 번호.
pub mod button {
    pub const LEFT: u8 = 0;
    pub const RIGHT: u8 = 1;
    pub const MIDDLE: u8 = 2;
    pub const BACK: u8 = 3; // X1
    pub const FORWARD: u8 = 4; // X2
}

/// 클라이언트 → 호스트
#[derive(Debug, Clone, PartialEq)]
pub enum ClientMsg {
    /// 프레임(영상) 좌표계 기준 절대 위치.
    MouseMove { x: u16, y: u16 },
    MouseButton { button: u8, down: bool },
    /// Windows 휠 단위(한 칸 = 120). 양수 dy = 위로, 양수 dx = 오른쪽.
    Wheel { dx: i32, dy: i32 },
    /// PC/AT 스캔코드 세트 1 (확장키는 extended = true, E0 접두).
    Key { scancode: u16, extended: bool, down: bool },
    /// 가상 키코드로 보내야 하는 특수 키 (한/영, 한자 등).
    VirtualKey { vk: u16, down: bool },
    /// 눌려 있는 모든 키/버튼 해제 (포커스 이탈 등).
    ReleaseAll,
    /// 클라이언트 쪽 Caps Lock 상태에 호스트를 맞춤.
    CapsLock { on: bool },
    /// 해당 seq 까지의 프레임을 표시(디코더에 투입) 완료.
    FrameAck { seq: u32 },
    RequestKeyframe,
    Clipboard { text: String },
    NextMonitor,
    /// `audio` = 지금 소리를 받을 수 있음 (꺼 두었거나 소리를 모르는 예전 클라이언트면 false).
    /// `screen` = 클라이언트 창이 있는 모니터의 크기(픽셀). 호스트가 해상도를 여기에 맞춘다. (0, 0) 이면 맞추지 않음.
    /// `mac` = 클라이언트가 맥. 맥 호스트는 맥이 아닌 기기의 단축키를 맥의 단축키로 바꾼다.
    /// 각각 0.6.0, 0.7.0, 0.7.1 에서 뒤에 덧붙인 값: 예전 호스트는 남는 바이트를 무시하고, 예전 클라이언트는 보내지 않는다.
    Ping { t: u64, audio: bool, screen: (u16, u16), mac: bool },
}

/// 호스트 → 클라이언트
#[derive(Debug, Clone, PartialEq)]
pub enum HostMsg {
    Hello { width: u16, height: u16, monitor: u8, monitor_count: u8, host_name: String },
    /// H.264 Annex-B 액세스 유닛 1개.
    Video { seq: u32, width: u16, height: u16, keyframe: bool, data: Vec<u8> },
    /// 새 커서 모양 (RGBA8, 비-프리멀티플라이드).
    CursorShape { id: u32, width: u16, height: u16, hot_x: u16, hot_y: u16, rgba: Vec<u8> },
    /// 이미 보낸 커서 모양을 다시 사용.
    CursorSet { id: u32 },
    CursorVisible { visible: bool },
    Clipboard { text: String },
    /// 상태 메시지 (빈 문자열이면 정상).
    Status { text: String },
    Pong { t: u64 },
    /// Opus 패킷 1개 (audio.rs 참고). 빈 데이터 = 소리가 멈춤.
    /// `Ping { audio: true }` 를 보낸 클라이언트에게만 보낸다 (예전 클라이언트는 모르는 메시지를 받으면 연결을 끊음).
    Audio { data: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError(pub &'static str);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "protocol decode error: {}", self.0)
    }
}
impl std::error::Error for DecodeError {}

// ---------------------------------------------------------------- 인코더/디코더 헬퍼

struct Enc(Vec<u8>);

impl Enc {
    fn new(tag: u8, cap: usize) -> Self {
        let mut v = Vec::with_capacity(cap + 1);
        v.push(tag);
        Enc(v)
    }
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn i32(&mut self, v: i32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }
    fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
    fn done(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

struct Dec<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.b.len() - self.p < n {
            return Err(DecodeError("truncated"));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, DecodeError> {
        Ok(self.u8()? != 0)
    }
    fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, DecodeError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> Result<&'a [u8], DecodeError> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> Result<String, DecodeError> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }
}

// ---------------------------------------------------------------- 클라이언트 메시지

impl ClientMsg {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ClientMsg::MouseMove { x, y } => Enc::new(0x01, 4).u16(*x).u16(*y).done(),
            ClientMsg::MouseButton { button, down } => Enc::new(0x02, 2).u8(*button).bool(*down).done(),
            ClientMsg::Wheel { dx, dy } => Enc::new(0x03, 8).i32(*dx).i32(*dy).done(),
            ClientMsg::Key { scancode, extended, down } => {
                Enc::new(0x04, 4).u16(*scancode).bool(*extended).bool(*down).done()
            }
            ClientMsg::VirtualKey { vk, down } => Enc::new(0x05, 3).u16(*vk).bool(*down).done(),
            ClientMsg::ReleaseAll => Enc::new(0x06, 0).done(),
            ClientMsg::CapsLock { on } => Enc::new(0x07, 1).bool(*on).done(),
            ClientMsg::FrameAck { seq } => Enc::new(0x08, 4).u32(*seq).done(),
            ClientMsg::RequestKeyframe => Enc::new(0x09, 0).done(),
            ClientMsg::Clipboard { text } => Enc::new(0x0A, text.len() + 4).str(text).done(),
            ClientMsg::NextMonitor => Enc::new(0x0B, 0).done(),
            ClientMsg::Ping { t, audio, screen, mac } => {
                Enc::new(0x0C, 14).u64(*t).bool(*audio).u16(screen.0).u16(screen.1).bool(*mac).done()
            }
        }
    }

    pub fn decode(b: &[u8]) -> Result<Self, DecodeError> {
        let mut d = Dec { b, p: 1 };
        let tag = *b.first().ok_or(DecodeError("empty"))?;
        Ok(match tag {
            0x01 => ClientMsg::MouseMove { x: d.u16()?, y: d.u16()? },
            0x02 => ClientMsg::MouseButton { button: d.u8()?, down: d.bool()? },
            0x03 => ClientMsg::Wheel { dx: d.i32()?, dy: d.i32()? },
            0x04 => ClientMsg::Key { scancode: d.u16()?, extended: d.bool()?, down: d.bool()? },
            0x05 => ClientMsg::VirtualKey { vk: d.u16()?, down: d.bool()? },
            0x06 => ClientMsg::ReleaseAll,
            0x07 => ClientMsg::CapsLock { on: d.bool()? },
            0x08 => ClientMsg::FrameAck { seq: d.u32()? },
            0x09 => ClientMsg::RequestKeyframe,
            0x0A => ClientMsg::Clipboard { text: d.string()? },
            0x0B => ClientMsg::NextMonitor,
            0x0C => ClientMsg::Ping {
                t: d.u64()?,
                audio: d.bool().unwrap_or(false),
                screen: (d.u16().unwrap_or(0), d.u16().unwrap_or(0)),
                mac: d.bool().unwrap_or(false),
            },
            _ => return Err(DecodeError("unknown client message")),
        })
    }
}

// ---------------------------------------------------------------- 호스트 메시지

/// 소리 메시지 태그 (호스트가 보내기 큐에 쌓인 소리를 셀 때도 쓴다)
pub const HOST_AUDIO: u8 = 0x89;

impl HostMsg {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            HostMsg::Hello { width, height, monitor, monitor_count, host_name } => Enc::new(0x81, 16 + host_name.len())
                .u16(*width)
                .u16(*height)
                .u8(*monitor)
                .u8(*monitor_count)
                .str(host_name)
                .done(),
            HostMsg::Video { seq, width, height, keyframe, data } => {
                encode_video(*seq, *width, *height, *keyframe, data)
            }
            HostMsg::CursorShape { id, width, height, hot_x, hot_y, rgba } => Enc::new(0x83, 16 + rgba.len())
                .u32(*id)
                .u16(*width)
                .u16(*height)
                .u16(*hot_x)
                .u16(*hot_y)
                .bytes(rgba)
                .done(),
            HostMsg::CursorSet { id } => Enc::new(0x84, 4).u32(*id).done(),
            HostMsg::CursorVisible { visible } => Enc::new(0x85, 1).bool(*visible).done(),
            HostMsg::Clipboard { text } => Enc::new(0x86, text.len() + 4).str(text).done(),
            HostMsg::Status { text } => Enc::new(0x87, text.len() + 4).str(text).done(),
            HostMsg::Pong { t } => Enc::new(0x88, 8).u64(*t).done(),
            HostMsg::Audio { data } => Enc::new(HOST_AUDIO, 4 + data.len()).bytes(data).done(),
        }
    }

    pub fn decode(b: &[u8]) -> Result<Self, DecodeError> {
        let mut d = Dec { b, p: 1 };
        let tag = *b.first().ok_or(DecodeError("empty"))?;
        Ok(match tag {
            0x81 => HostMsg::Hello {
                width: d.u16()?,
                height: d.u16()?,
                monitor: d.u8()?,
                monitor_count: d.u8()?,
                host_name: d.string()?,
            },
            0x82 => HostMsg::Video {
                seq: d.u32()?,
                width: d.u16()?,
                height: d.u16()?,
                keyframe: d.bool()?,
                data: d.bytes()?.to_vec(),
            },
            0x83 => HostMsg::CursorShape {
                id: d.u32()?,
                width: d.u16()?,
                height: d.u16()?,
                hot_x: d.u16()?,
                hot_y: d.u16()?,
                rgba: d.bytes()?.to_vec(),
            },
            0x84 => HostMsg::CursorSet { id: d.u32()? },
            0x85 => HostMsg::CursorVisible { visible: d.bool()? },
            0x86 => HostMsg::Clipboard { text: d.string()? },
            0x87 => HostMsg::Status { text: d.string()? },
            0x88 => HostMsg::Pong { t: d.u64()? },
            HOST_AUDIO => HostMsg::Audio { data: d.bytes()?.to_vec() },
            _ => return Err(DecodeError("unknown host message")),
        })
    }
}

/// 영상 메시지를 (중간 복사 없이) 바로 인코딩.
pub fn encode_video(seq: u32, width: u16, height: u16, keyframe: bool, data: &[u8]) -> Vec<u8> {
    Enc::new(0x82, 16 + data.len()).u32(seq).u16(width).u16(height).bool(keyframe).bytes(data).done()
}

/// 줄바꿈을 `\n` 으로 통일 (Windows → mac).
pub fn to_unix_newlines(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// 줄바꿈을 `\r\n` 으로 통일 (mac → Windows).
pub fn to_windows_newlines(s: &str) -> String {
    let unix = to_unix_newlines(s);
    unix.replace('\n', "\r\n")
}

/// 클립보드 최대 크기 (바이트). 이보다 크면 동기화하지 않는다.
pub const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_client() {
        let msgs = vec![
            ClientMsg::MouseMove { x: 100, y: 2000 },
            ClientMsg::MouseButton { button: button::RIGHT, down: true },
            ClientMsg::Wheel { dx: -5, dy: 240 },
            ClientMsg::Key { scancode: 0x1D, extended: true, down: false },
            ClientMsg::VirtualKey { vk: 0x15, down: true },
            ClientMsg::ReleaseAll,
            ClientMsg::CapsLock { on: true },
            ClientMsg::FrameAck { seq: 77 },
            ClientMsg::RequestKeyframe,
            ClientMsg::Clipboard { text: "안녕 hello\n".into() },
            ClientMsg::NextMonitor,
            ClientMsg::Ping { t: u64::MAX - 3, audio: true, screen: (1680, 1050), mac: true },
            ClientMsg::Ping { t: 1, audio: false, screen: (0, 0), mac: false },
        ];
        for m in msgs {
            assert_eq!(ClientMsg::decode(&m.encode()).unwrap(), m);
        }
    }

    #[test]
    fn roundtrip_host() {
        let msgs = vec![
            HostMsg::Hello { width: 3840, height: 2160, monitor: 0, monitor_count: 2, host_name: "PC".into() },
            HostMsg::Video { seq: 9, width: 1920, height: 1080, keyframe: true, data: vec![0, 0, 0, 1, 0x67] },
            HostMsg::CursorShape { id: 3, width: 2, height: 1, hot_x: 0, hot_y: 0, rgba: vec![1; 8] },
            HostMsg::CursorSet { id: 3 },
            HostMsg::CursorVisible { visible: false },
            HostMsg::Clipboard { text: "x".into() },
            HostMsg::Status { text: String::new() },
            HostMsg::Pong { t: 5 },
            HostMsg::Audio { data: vec![0xFC, 1, 2, 3] },
            HostMsg::Audio { data: Vec::new() },
        ];
        for m in msgs {
            assert_eq!(HostMsg::decode(&m.encode()).unwrap(), m);
        }
    }

    /// 0.5.x 는 핑을 태그 + u64 로만, 0.6.x 는 소리 표시까지, 0.7.0 은 화면 크기까지만 보낸다
    #[test]
    fn ping_from_older_versions() {
        let b = ClientMsg::Ping { t: 7, audio: true, screen: (1680, 1050), mac: true }.encode();
        let old = |len: usize| ClientMsg::decode(&b[..len]).unwrap();
        assert_eq!(old(9), ClientMsg::Ping { t: 7, audio: false, screen: (0, 0), mac: false });
        assert_eq!(old(10), ClientMsg::Ping { t: 7, audio: true, screen: (0, 0), mac: false });
        assert_eq!(old(14), ClientMsg::Ping { t: 7, audio: true, screen: (1680, 1050), mac: false });
        assert_eq!(b.len(), 15);
    }

    #[test]
    fn truncated_is_error() {
        let b = ClientMsg::Wheel { dx: 1, dy: 2 }.encode();
        assert!(ClientMsg::decode(&b[..b.len() - 1]).is_err());
    }

    #[test]
    fn newlines() {
        assert_eq!(to_windows_newlines("a\nb\r\nc"), "a\r\nb\r\nc");
        assert_eq!(to_unix_newlines("a\r\nb"), "a\nb");
    }
}
