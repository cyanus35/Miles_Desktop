//! 인증 + 암호화 TCP 채널.
//!
//! 핸드셰이크: Noise `NNpsk0_25519_ChaChaPoly_BLAKE2s`
//! - 공유 키(접속 키)를 Argon2id 로 늘려 만든 32바이트 PSK 로 양쪽을 상호 인증
//! - 매 연결마다 임시 X25519 키 교환 → 전방향 안전성(forward secrecy)
//! - 이후 모든 데이터는 ChaCha20-Poly1305 로 암호화/무결성 보호
//!
//! 와이어 형식
//! ```text
//! 클라이언트 → 호스트 : "RDESK\0" + u16 버전
//! 호스트 → 클라이언트 : 상태 1바이트 (1=계속, 2=버전 불일치, 3=잠시 차단됨)
//! 이후 레코드         : [u16 BE 길이][암호문]   (길이 0 = 인증 실패 통지)
//! 레코드 평문 스트림   : [u32 LE 메시지 길이][메시지] 가 이어 붙어 있음
//! ```

use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use snow::{Builder, StatelessTransportState};

const NOISE_PARAMS: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE: &[u8] = b"RemoteDesk protocol v1";
const MAGIC: &[u8; 6] = b"RDESK\0";
const TAG_LEN: usize = 16;
const MAX_RECORD: usize = 65535;
const MAX_PLAIN_PER_RECORD: usize = MAX_RECORD - TAG_LEN;
/// 메시지 최대 크기 (32 MiB). 그 이상은 프로토콜 오류로 간주.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;

pub const STATUS_OK: u8 = 1;
pub const STATUS_VERSION_MISMATCH: u8 = 2;
pub const STATUS_BLOCKED: u8 = 3;

#[derive(Debug)]
pub enum HandshakeError {
    Io(io::Error),
    /// 상대가 Miles Desktop 가 아님.
    BadMagic,
    VersionMismatch { peer: u16 },
    /// 접속 키 불일치.
    AuthFailed,
    /// 인증 실패가 반복되어 호스트가 잠시 차단함.
    Blocked,
    Crypto(String),
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HandshakeError::Io(e) => write!(f, "네트워크 오류: {e}"),
            HandshakeError::BadMagic => write!(f, "Miles Desktop 프로그램이 아닌 상대입니다"),
            HandshakeError::VersionMismatch { peer } => {
                write!(f, "프로토콜 버전 불일치 (상대 v{peer}, 내 v{})", crate::PROTOCOL_VERSION)
            }
            HandshakeError::AuthFailed => write!(f, "인증 실패: 접속 키가 일치하지 않습니다"),
            HandshakeError::Blocked => write!(f, "인증 실패가 반복되어 호스트가 잠시 접속을 막았습니다 (1분 후 재시도)"),
            HandshakeError::Crypto(e) => write!(f, "암호화 오류: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

impl From<io::Error> for HandshakeError {
    fn from(e: io::Error) -> Self {
        HandshakeError::Io(e)
    }
}

impl From<snow::Error> for HandshakeError {
    fn from(e: snow::Error) -> Self {
        HandshakeError::Crypto(e.to_string())
    }
}

// ---------------------------------------------------------------- 키

/// 접속 키 문자열 → 32바이트 PSK (Argon2id, 약 0.1~0.3초).
///
/// 앞뒤 공백만 제거하며 대소문자는 구분한다.
pub fn derive_psk(key: &str) -> [u8; 32] {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(19 * 1024, 2, 1, Some(32)).expect("argon2 params");
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon
        .hash_password_into(key.trim().as_bytes(), b"RemoteDesk/psk/v1", &mut out)
        .expect("argon2 hash");
    out
}

/// 무작위 접속 키 생성: `XXXXX-XXXXX-XXXXX-XXXXX` (100비트, 헷갈리는 글자 제외).
pub fn generate_key() -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut raw = [0u8; 20];
    getrandom::fill(&mut raw).expect("OS random source");
    let mut s = String::with_capacity(23);
    for (i, b) in raw.iter().enumerate() {
        if i > 0 && i % 5 == 0 {
            s.push('-');
        }
        s.push(ALPHABET[(*b as usize) % 32] as char);
    }
    s
}

// ---------------------------------------------------------------- 핸드셰이크

fn write_frame(w: &mut impl Write, data: &[u8]) -> io::Result<()> {
    let mut buf = Vec::with_capacity(2 + data.len());
    buf.extend_from_slice(&(data.len() as u16).to_be_bytes());
    buf.extend_from_slice(data);
    w.write_all(&buf)
}

fn read_frame(r: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 2];
    r.read_exact(&mut len)?;
    let n = u16::from_be_bytes(len) as usize;
    if n > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "handshake frame too large"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// 클라이언트 측 핸드셰이크. 성공 시 암호화 채널 반환.
pub fn client_handshake(mut stream: TcpStream, psk: &[u8; 32]) -> Result<Channel, HandshakeError> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let mut hello = Vec::with_capacity(8);
    hello.extend_from_slice(MAGIC);
    hello.extend_from_slice(&crate::PROTOCOL_VERSION.to_le_bytes());
    stream.write_all(&hello)?;

    let mut status = [0u8; 1];
    stream.read_exact(&mut status)?;
    match status[0] {
        STATUS_OK => {}
        STATUS_VERSION_MISMATCH => {
            let mut v = [0u8; 2];
            let peer = if stream.read_exact(&mut v).is_ok() { u16::from_le_bytes(v) } else { 0 };
            return Err(HandshakeError::VersionMismatch { peer });
        }
        STATUS_BLOCKED => return Err(HandshakeError::Blocked),
        _ => return Err(HandshakeError::BadMagic),
    }

    let mut hs = Builder::new(NOISE_PARAMS.parse()?).psk(0, psk)?.prologue(PROLOGUE)?.build_initiator()?;
    let mut buf = [0u8; 256];
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(&mut stream, &buf[..n])?;

    let reply = match read_frame(&mut stream, 1024) {
        Ok(r) => r,
        // 키가 틀리면 호스트가 길이 0 프레임을 보내거나 바로 끊는다
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(HandshakeError::AuthFailed),
        Err(e) => return Err(e.into()),
    };
    if reply.is_empty() {
        return Err(HandshakeError::AuthFailed);
    }
    let mut payload = [0u8; 256];
    hs.read_message(&reply, &mut payload).map_err(|_| HandshakeError::AuthFailed)?;
    let ts = hs.into_stateless_transport_mode()?;
    Channel::new(stream, ts)
}

/// 호스트 측 핸드셰이크 1단계: 매직/버전 확인.
/// `blocked` 가 true 면 차단 상태를 알리고 실패를 반환한다.
pub fn host_handshake(mut stream: TcpStream, psk: &[u8; 32], blocked: bool) -> Result<Channel, HandshakeError> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let mut hello = [0u8; 8];
    stream.read_exact(&mut hello)?;
    if &hello[..6] != MAGIC {
        return Err(HandshakeError::BadMagic);
    }
    let peer_version = u16::from_le_bytes([hello[6], hello[7]]);
    if peer_version != crate::PROTOCOL_VERSION {
        let mut r = vec![STATUS_VERSION_MISMATCH];
        r.extend_from_slice(&crate::PROTOCOL_VERSION.to_le_bytes());
        let _ = stream.write_all(&r);
        return Err(HandshakeError::VersionMismatch { peer: peer_version });
    }
    if blocked {
        let _ = stream.write_all(&[STATUS_BLOCKED]);
        return Err(HandshakeError::Blocked);
    }
    stream.write_all(&[STATUS_OK])?;

    let mut hs = Builder::new(NOISE_PARAMS.parse()?).psk(0, psk)?.prologue(PROLOGUE)?.build_responder()?;
    let msg1 = read_frame(&mut stream, 1024)?;
    let mut payload = [0u8; 256];
    if hs.read_message(&msg1, &mut payload).is_err() {
        let _ = write_frame(&mut stream, &[]);
        let _ = stream.shutdown(Shutdown::Both);
        return Err(HandshakeError::AuthFailed);
    }
    let mut buf = [0u8; 256];
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(&mut stream, &buf[..n])?;
    let ts = hs.into_stateless_transport_mode()?;
    Channel::new(stream, ts)
}

// ---------------------------------------------------------------- 전송 계층

/// 핸드셰이크가 끝난 암호화 채널. `split()` 으로 읽기/쓰기 쪽을 나눠 각자 스레드에서 사용.
pub struct Channel {
    pub reader: SecureReader,
    pub writer: SecureWriter,
    /// 연결을 강제로 끊을 때 사용 (`shutdown`).
    pub control: TcpStream,
}

impl Channel {
    fn new(stream: TcpStream, ts: StatelessTransportState) -> Result<Self, HandshakeError> {
        let ts = Arc::new(ts);
        // 세션 중에는 ping 주기(2초)보다 충분히 긴 타임아웃: 응답이 없으면 끊긴 것으로 판단
        stream.set_read_timeout(Some(Duration::from_secs(12)))?;
        stream.set_write_timeout(Some(Duration::from_secs(12)))?;
        let control = stream.try_clone()?;
        let write_stream = stream.try_clone()?;
        Ok(Channel {
            reader: SecureReader {
                stream: BufReader::with_capacity(128 * 1024, stream),
                ts: ts.clone(),
                nonce: 0,
                plain: Vec::with_capacity(256 * 1024),
                pos: 0,
                cipher: vec![0u8; MAX_RECORD],
            },
            writer: SecureWriter { stream: write_stream, ts, nonce: 0, plain: Vec::new(), out: Vec::new() },
            control,
        })
    }
}

pub struct SecureWriter {
    stream: TcpStream,
    ts: Arc<StatelessTransportState>,
    nonce: u64,
    plain: Vec<u8>,
    out: Vec<u8>,
}

impl SecureWriter {
    /// 메시지 하나를 암호화해 전송 (한 번의 write 호출).
    pub fn send(&mut self, msg: &[u8]) -> io::Result<()> {
        self.queue(msg)?;
        self.flush()
    }

    /// 메시지를 내부 버퍼에 암호화해 쌓아둔다. `flush()` 로 전송.
    pub fn queue(&mut self, msg: &[u8]) -> io::Result<()> {
        if msg.len() > MAX_MESSAGE {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "message too large"));
        }
        self.plain.clear();
        self.plain.extend_from_slice(&(msg.len() as u32).to_le_bytes());
        self.plain.extend_from_slice(msg);
        for chunk in self.plain.chunks(MAX_PLAIN_PER_RECORD) {
            let start = self.out.len();
            self.out.resize(start + 2 + chunk.len() + TAG_LEN, 0);
            let n = self
                .ts
                .write_message(self.nonce, chunk, &mut self.out[start + 2..])
                .map_err(|e| io::Error::other(e.to_string()))?;
            self.nonce += 1;
            self.out[start..start + 2].copy_from_slice(&(n as u16).to_be_bytes());
            self.out.truncate(start + 2 + n);
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        let r = self.stream.write_all(&self.out);
        self.out.clear();
        // 큰 프레임 뒤에 버퍼가 과도하게 남지 않도록
        if self.out.capacity() > 4 * 1024 * 1024 {
            self.out.shrink_to(256 * 1024);
        }
        r
    }
}

pub struct SecureReader {
    stream: BufReader<TcpStream>,
    ts: Arc<StatelessTransportState>,
    nonce: u64,
    plain: Vec<u8>,
    pos: usize,
    cipher: Vec<u8>,
}

impl SecureReader {
    fn read_record(&mut self) -> io::Result<()> {
        let mut len = [0u8; 2];
        self.stream.read_exact(&mut len)?;
        let n = u16::from_be_bytes(len) as usize;
        if n < TAG_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "record too short"));
        }
        self.stream.read_exact(&mut self.cipher[..n])?;
        let start = self.plain.len();
        self.plain.resize(start + n, 0);
        let m = self
            .ts
            .read_message(self.nonce, &self.cipher[..n], &mut self.plain[start..])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "decryption failed (tampered or desynced)"))?;
        self.nonce += 1;
        self.plain.truncate(start + m);
        Ok(())
    }

    /// 메시지 하나를 받을 때까지 블록.
    pub fn recv(&mut self) -> io::Result<Vec<u8>> {
        loop {
            let avail = self.plain.len() - self.pos;
            if avail >= 4 {
                let len = u32::from_le_bytes(self.plain[self.pos..self.pos + 4].try_into().unwrap()) as usize;
                if len > MAX_MESSAGE {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
                }
                if avail >= 4 + len {
                    let msg = self.plain[self.pos + 4..self.pos + 4 + len].to_vec();
                    self.pos += 4 + len;
                    if self.pos == self.plain.len() {
                        self.plain.clear();
                        self.pos = 0;
                    }
                    return Ok(msg);
                }
            }
            if self.pos > 0 && self.pos * 2 > self.plain.len() {
                self.plain.drain(..self.pos);
                self.pos = 0;
            }
            self.read_record()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn key_format() {
        let k = generate_key();
        assert_eq!(k.len(), 23);
        assert_eq!(k.matches('-').count(), 3);
        assert_ne!(generate_key(), k);
    }

    #[test]
    fn handshake_and_transfer() {
        let psk = derive_psk("test-key");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut ch = host_handshake(s, &psk, false).unwrap();
            let big = ch.reader.recv().unwrap();
            assert_eq!(big.len(), 300_000);
            assert!(big.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
            let small = ch.reader.recv().unwrap();
            ch.writer.send(&small).unwrap();
        });
        let s = TcpStream::connect(addr).unwrap();
        let mut ch = client_handshake(s, &psk).unwrap();
        let big: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
        ch.writer.send(&big).unwrap();
        ch.writer.send(b"ping").unwrap();
        assert_eq!(ch.reader.recv().unwrap(), b"ping");
        host.join().unwrap();
    }

    #[test]
    fn wrong_key_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let r = host_handshake(s, &derive_psk("right"), false);
            assert!(matches!(r, Err(HandshakeError::AuthFailed)));
        });
        let s = TcpStream::connect(addr).unwrap();
        let r = client_handshake(s, &derive_psk("wrong"));
        assert!(matches!(r, Err(HandshakeError::AuthFailed)), "{:?}", r.err());
        host.join().unwrap();
    }
}
