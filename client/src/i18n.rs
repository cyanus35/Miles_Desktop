//! 연결 창에 보이는 글(창 제목의 상태)을 대시보드에서 고른 언어로.
//!
//! 언어: `--lang` (대시보드가 넘겨줌) → 상태 폴더의 `ui-lang` 파일 → 한국어.
//! 로그 줄("원격 화면 …", "연결됨", "연결 끊김: …", "호스트: …")은 대시보드가 읽어서 연결 상태를 판단하므로
//! 언어와 상관없이 한국어로 둔다 (panel/src/main.rs viewer_state).

use std::fmt::Display;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use miles_common::secure::HandshakeError;

/// 대시보드(panel)의 LANGS 와 같은 순서
pub const LANGS: [&str; 8] = ["ko", "zh", "ja", "en", "ru", "es", "de", "fr"];

static LANG: AtomicUsize = AtomicUsize::new(0);

/// 언어 코드로 설정. 모르는 코드면 false (그대로 둔다)
pub fn set(code: &str) -> bool {
    let code = code.trim().to_ascii_lowercase();
    match LANGS.iter().position(|l| *l == code) {
        Some(i) => {
            LANG.store(i, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// `--lang` 값이 있으면 그것, 없거나 모르는 값이면 상태 폴더의 `ui-lang`
pub fn init(arg: Option<&str>, state_dir: &Path) {
    if arg.is_some_and(set) {
        return;
    }
    if let Ok(s) = std::fs::read_to_string(state_dir.join("ui-lang")) {
        set(&s);
    }
}

/// [한국어, 中文, 日本語, English, Русский, Español, Deutsch, Français] 에서 지금 언어의 글.
/// `{0}`, `{1}` … 은 args 로 바뀐다.
fn tr(row: [&str; 8], args: &[&dyn Display]) -> String {
    let mut s = row[LANG.load(Ordering::Relaxed).min(7)].to_string();
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{i}}}"), &a.to_string());
    }
    s
}

pub fn starting() -> String {
    tr(["시작 중...", "正在启动...", "起動中...", "Starting...", "Запуск...", "Iniciando...", "Wird gestartet...", "Démarrage..."], &[])
}

pub fn checking_key() -> String {
    tr(
        [
            "접속 키 확인 중...",
            "正在验证访问密钥...",
            "アクセスキーを確認中...",
            "Checking access key...",
            "Проверка ключа доступа...",
            "Comprobando la clave de acceso...",
            "Zugangsschlüssel wird geprüft...",
            "Vérification de la clé d'accès...",
        ],
        &[],
    )
}

pub fn connecting(addr: &str) -> String {
    tr(
        [
            "{0} 에 연결 중...",
            "正在连接 {0}...",
            "{0} に接続中...",
            "Connecting to {0}...",
            "Подключение к {0}...",
            "Conectando con {0}...",
            "Verbindung mit {0} wird hergestellt...",
            "Connexion à {0}...",
        ],
        &[&addr],
    )
}

pub fn reconnecting(attempt: u32) -> String {
    tr(
        [
            "재연결 중... ({0}번째)",
            "正在重新连接...（第 {0} 次）",
            "再接続中...（{0} 回目）",
            "Reconnecting... (attempt {0})",
            "Повторное подключение... (попытка {0})",
            "Reconectando... (intento {0})",
            "Neuer Verbindungsversuch... (Versuch {0})",
            "Reconnexion... (tentative {0})",
        ],
        &[&attempt],
    )
}

pub fn connect_failed(e: &dyn Display) -> String {
    tr(
        [
            "연결 실패: {0}",
            "连接失败：{0}",
            "接続失敗: {0}",
            "Connection failed: {0}",
            "Не удалось подключиться: {0}",
            "Error de conexión: {0}",
            "Verbindung fehlgeschlagen: {0}",
            "Échec de la connexion : {0}",
        ],
        &[e],
    )
}

pub fn connection_lost(e: &std::io::Error) -> String {
    let row = [
        "연결 끊김: {0}",
        "连接已断开：{0}",
        "接続切断: {0}",
        "Disconnected: {0}",
        "Соединение потеряно: {0}",
        "Desconectado: {0}",
        "Verbindung getrennt: {0}",
        "Déconnecté : {0}",
    ];
    // 상대가 연결을 닫았을 뿐이면 덧붙일 설명이 없다 (영어로 된 내부 문구가 창 제목에 보이지 않게)
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        return tr(row, &[]).trim_end_matches([' ', ':', '：', '{', '0', '}']).to_string();
    }
    tr(row, &[e])
}

pub fn window_closed() -> String {
    tr(
        [
            "창이 닫힘",
            "窗口已关闭",
            "ウィンドウが閉じられました",
            "Window closed",
            "Окно закрыто",
            "Ventana cerrada",
            "Fenster geschlossen",
            "Fenêtre fermée",
        ],
        &[],
    )
}

pub fn monitor(index: u8, count: u8) -> String {
    tr(
        ["모니터 {0}/{1}", "显示器 {0}/{1}", "モニター {0}/{1}", "Monitor {0}/{1}", "Монитор {0}/{1}", "Monitor {0}/{1}", "Monitor {0}/{1}", "Écran {0}/{1}"],
        &[&index, &count],
    )
}

/// 원격 소리를 꺼 둔 상태 (단축키 S)
pub fn muted() -> String {
    tr(["소리 끔", "已静音", "ミュート中", "Muted", "Звук выключен", "Silenciado", "Stumm", "Son coupé"], &[])
}

pub fn render_failed() -> String {
    tr(
        [
            "화면 출력 초기화 실패",
            "无法初始化画面输出",
            "画面出力を初期化できませんでした",
            "Could not initialize the display output",
            "Не удалось инициализировать вывод изображения",
            "No se pudo iniciar la salida de pantalla",
            "Bildausgabe konnte nicht initialisiert werden",
            "Impossible d'initialiser l'affichage",
        ],
        &[],
    )
}

/// 이 기기가 원격 제어되는 중이면 다른 기기에 연결하지 않는다 (서로 제어하면 화면이 끝없이 겹침)
pub fn host_live() -> String {
    tr(
        [
            "이 기기가 지금 다른 기기에서 원격 제어되고 있어 연결할 수 없습니다 · 그 연결이 끝난 뒤 다시 시도하세요",
            "此设备正被其他设备远程控制，无法连接 · 请在该连接结束后重试",
            "このデバイスは現在ほかのデバイスから遠隔操作されているため接続できません · その接続が終わってから再度お試しください",
            "This device is being remotely controlled by another device, so it cannot connect · Try again after that session ends",
            "Это устройство сейчас управляется удалённо с другого устройства, поэтому подключиться нельзя · Повторите попытку после завершения того сеанса",
            "Este equipo está siendo controlado de forma remota por otro y no puede conectarse · Inténtelo de nuevo cuando termine esa sesión",
            "Dieses Gerät wird gerade von einem anderen Gerät ferngesteuert und kann sich nicht verbinden · Versuchen Sie es nach dem Ende dieser Sitzung erneut",
            "Cet appareil est contrôlé à distance par un autre appareil et ne peut pas se connecter · Réessayez une fois cette session terminée",
        ],
        &[],
    )
}

pub fn addr_not_found() -> String {
    tr(
        [
            "주소를 찾을 수 없습니다",
            "找不到该地址",
            "アドレスが見つかりません",
            "Address not found",
            "Адрес не найден",
            "No se encontró la dirección",
            "Adresse nicht gefunden",
            "Adresse introuvable",
        ],
        &[],
    )
}

pub fn config_needed(path: &dyn Display) -> String {
    tr(
        [
            "설정 필요 — 터미널에서 'Miles_Desktop_Client --setup' 실행 ({0})",
            "需要设置 — 请在终端中运行 'Miles_Desktop_Client --setup'（{0}）",
            "設定が必要です — ターミナルで 'Miles_Desktop_Client --setup' を実行してください（{0}）",
            "Setup needed — run 'Miles_Desktop_Client --setup' in a terminal ({0})",
            "Требуется настройка — выполните в терминале 'Miles_Desktop_Client --setup' ({0})",
            "Se necesita configuración: ejecute 'Miles_Desktop_Client --setup' en un terminal ({0})",
            "Einrichtung erforderlich – führen Sie im Terminal 'Miles_Desktop_Client --setup' aus ({0})",
            "Configuration requise — exécutez 'Miles_Desktop_Client --setup' dans un terminal ({0})",
        ],
        &[path],
    )
}

/// 연결 과정의 오류. 한국어는 common::secure 의 Display 와 같다 (secure.rs 는 통신 호환 때문에 바꾸지 않는다)
pub fn handshake(e: &HandshakeError) -> String {
    match e {
        HandshakeError::Io(io) => tr(
            [
                "네트워크 오류: {0}",
                "网络错误：{0}",
                "ネットワークエラー: {0}",
                "Network error: {0}",
                "Ошибка сети: {0}",
                "Error de red: {0}",
                "Netzwerkfehler: {0}",
                "Erreur réseau : {0}",
            ],
            &[io],
        ),
        HandshakeError::BadMagic => tr(
            [
                "Miles Desktop 프로그램이 아닌 상대입니다",
                "对方不是 Miles Desktop 程序",
                "接続先は Miles Desktop ではありません",
                "The other side is not Miles Desktop",
                "На другой стороне не Miles Desktop",
                "El otro extremo no es Miles Desktop",
                "Die Gegenstelle ist kein Miles Desktop",
                "L'autre côté n'est pas Miles Desktop",
            ],
            &[],
        ),
        HandshakeError::VersionMismatch { peer } => tr(
            [
                "프로토콜 버전 불일치 (상대 v{0}, 내 v{1})",
                "协议版本不一致（对方 v{0}，本机 v{1}）",
                "プロトコルのバージョンが一致しません（相手 v{0}、こちら v{1}）",
                "Protocol version mismatch (remote v{0}, this device v{1})",
                "Несовпадение версии протокола (удалённая v{0}, эта v{1})",
                "Versión de protocolo incompatible (remoto v{0}, este v{1})",
                "Protokollversion stimmt nicht überein (Gegenstelle v{0}, dieses Gerät v{1})",
                "Version de protocole incompatible (distant v{0}, cet appareil v{1})",
            ],
            &[peer, &miles_common::PROTOCOL_VERSION],
        ),
        HandshakeError::AuthFailed => tr(
            [
                "인증 실패: 접속 키가 일치하지 않습니다",
                "认证失败：访问密钥不匹配",
                "認証失敗: アクセスキーが一致しません",
                "Authentication failed: the access key does not match",
                "Ошибка аутентификации: ключ доступа не совпадает",
                "Error de autenticación: la clave de acceso no coincide",
                "Authentifizierung fehlgeschlagen: Der Zugangsschlüssel stimmt nicht überein",
                "Échec de l'authentification : la clé d'accès ne correspond pas",
            ],
            &[],
        ),
        HandshakeError::Blocked => tr(
            [
                "인증 실패가 반복되어 호스트가 잠시 접속을 막았습니다 (1분 후 재시도)",
                "认证多次失败，主机已暂时阻止连接（1 分钟后重试）",
                "認証の失敗が続いたため、ホストが一時的に接続をブロックしました（1 分後に再試行）",
                "Too many failed attempts; the host is temporarily blocking connections (retrying in 1 minute)",
                "Слишком много неудачных попыток, хост временно блокирует подключения (повтор через 1 минуту)",
                "Demasiados intentos fallidos; el host bloquea las conexiones temporalmente (reintento en 1 minuto)",
                "Zu viele Fehlversuche – der Host blockiert Verbindungen vorübergehend (neuer Versuch in 1 Minute)",
                "Trop d'échecs : l'hôte bloque temporairement les connexions (nouvel essai dans 1 minute)",
            ],
            &[],
        ),
        HandshakeError::Crypto(c) => tr(
            [
                "암호화 오류: {0}",
                "加密错误：{0}",
                "暗号化エラー: {0}",
                "Encryption error: {0}",
                "Ошибка шифрования: {0}",
                "Error de cifrado: {0}",
                "Verschlüsselungsfehler: {0}",
                "Erreur de chiffrement : {0}",
            ],
            &[c],
        ),
    }
}

/// 호스트가 보내는 대기 안내(한국어, host/src/session.rs)를 지금 언어로. 모르는 문장은 그대로
pub fn host_status(s: &str) -> String {
    if LANG.load(Ordering::Relaxed) == 0 || s.is_empty() {
        return s.to_string();
    }
    if s.starts_with("이 기기는 지금 다른 기기에 연결해 사용 중입니다") {
        return tr(
            [
                "",
                "远程设备正在连接其他设备 · 关闭那边的连接窗口后将自动连接",
                "接続先のデバイスはほかのデバイスに接続中です · その接続ウィンドウを閉じると自動的に接続されます",
                "The remote device is connected to another device · connects automatically when that window is closed",
                "Удалённое устройство подключено к другому · подключение произойдёт автоматически после закрытия того окна",
                "El equipo remoto está conectado a otro · se conectará automáticamente al cerrar esa ventana",
                "Das entfernte Gerät ist mit einem anderen Gerät verbunden · die Verbindung erfolgt automatisch, sobald dieses Fenster geschlossen wird",
                "L'appareil distant est connecté à un autre appareil · connexion automatique à la fermeture de cette fenêtre",
            ],
            &[],
        );
    }
    if s.starts_with("이 기기의 다른 Miles Desktop 창이 이미 연결되어 있습니다") {
        return tr(
            [
                "",
                "此设备上的另一个 Miles Desktop 窗口已连接 · 关闭该窗口后将自动连接",
                "このデバイスの別の Miles Desktop ウィンドウがすでに接続しています · そのウィンドウを閉じると自動的に接続されます",
                "Another Miles Desktop window on this device is already connected · connects automatically when it is closed",
                "Другое окно Miles Desktop на этом устройстве уже подключено · подключение произойдёт автоматически после его закрытия",
                "Otra ventana de Miles Desktop de este equipo ya está conectada · se conectará automáticamente al cerrarla",
                "Ein anderes Miles-Desktop-Fenster auf diesem Gerät ist bereits verbunden · die Verbindung erfolgt automatisch, sobald es geschlossen wird",
                "Une autre fenêtre Miles Desktop de cet appareil est déjà connectée · connexion automatique à sa fermeture",
            ],
            &[],
        );
    }
    if let Some(rest) = s.strip_prefix("다른 기기(") {
        if let Some((who, _)) = rest.split_once(")가 사용 중입니다") {
            let who = if who == "다른 기기" { "?" } else { who };
            return tr(
                [
                    "",
                    "其他设备（{0}）正在使用 · 使用结束后将自动连接",
                    "ほかのデバイス（{0}）が使用中です · 使用が終わると自動的に接続されます",
                    "Another device ({0}) is using it · connects automatically when it is free",
                    "Устройство занято ({0}) · подключение произойдёт автоматически, когда оно освободится",
                    "Otro equipo ({0}) lo está usando · se conectará automáticamente cuando quede libre",
                    "Ein anderes Gerät ({0}) verwendet es · die Verbindung erfolgt automatisch, sobald es frei ist",
                    "Un autre appareil ({0}) l'utilise · connexion automatique dès qu'il sera libre",
                ],
                &[&who],
            );
        }
    }
    if s.starts_with("모니터가 꺼져 있거나 연결되어 있지 않아서 가상 모니터를") {
        return tr(
            [
                "",
                "远程设备的显示器已关闭或未连接 · 正在开启虚拟显示器",
                "接続先のモニターがオフか未接続です · 仮想モニターをオンにしています",
                "The remote device has no monitor on · turning on a virtual one",
                "На удалённом устройстве нет включённого монитора · включается виртуальный",
                "El equipo remoto no tiene ningún monitor encendido · activando uno virtual",
                "Am entfernten Gerät ist kein Monitor eingeschaltet · ein virtueller wird eingeschaltet",
                "Aucun moniteur n'est allumé sur l'appareil distant · activation d'un moniteur virtuel",
            ],
            &[],
        );
    }
    if s.starts_with("모니터가 꺼져 있거나 연결되어 있지 않아서 화면을") {
        return tr(
            [
                "",
                "远程设备的显示器已关闭或未连接，无法发送画面 · 打开显示器后将继续",
                "接続先のモニターがオフか未接続のため、画面を送信できません · モニターをオンにすると再開します",
                "The remote device has no monitor on, so there is no picture · continues when a monitor is turned on",
                "На удалённом устройстве нет включённого монитора, поэтому нет изображения · оно появится, когда монитор включат",
                "El equipo remoto no tiene ningún monitor encendido y no hay imagen · continuará cuando se encienda un monitor",
                "Am entfernten Gerät ist kein Monitor eingeschaltet, daher gibt es kein Bild · es geht weiter, sobald ein Monitor eingeschaltet wird",
                "Aucun moniteur n'est allumé sur l'appareil distant, il n'y a donc pas d'image · reprise dès qu'un moniteur est allumé",
            ],
            &[],
        );
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // 언어는 전역 값이라 테스트끼리 겹치지 않게 차례로
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn korean_matches_previous_wording() {
        let _g = SERIAL.lock().unwrap();
        set("ko");
        assert_eq!(starting(), "시작 중...");
        assert_eq!(connecting("100.1.2.3:47800"), "100.1.2.3:47800 에 연결 중...");
        assert_eq!(reconnecting(3), "재연결 중... (3번째)");
        assert_eq!(monitor(1, 2), "모니터 1/2");
        // 한국어 오류 글은 common::secure 의 Display 와 같아야 한다
        for e in [
            HandshakeError::BadMagic,
            HandshakeError::VersionMismatch { peer: 2 },
            HandshakeError::AuthFailed,
            HandshakeError::Blocked,
            HandshakeError::Crypto("x".into()),
            HandshakeError::Io(std::io::Error::other("y")),
        ] {
            assert_eq!(handshake(&e), e.to_string());
        }
        let wait = "다른 기기(laptop)가 사용 중입니다 · 사용이 끝나면 자동으로 연결됩니다";
        assert_eq!(host_status(wait), wait);
        assert_eq!(connection_lost(&std::io::Error::other("y")), "연결 끊김: y");
        assert_eq!(connection_lost(&std::io::ErrorKind::UnexpectedEof.into()), "연결 끊김");
    }

    #[test]
    fn other_languages() {
        let _g = SERIAL.lock().unwrap();
        assert!(set("EN"));
        assert!(!set("xx")); // 모르는 코드는 무시
        assert_eq!(reconnecting(2), "Reconnecting... (attempt 2)");
        assert_eq!(handshake(&HandshakeError::AuthFailed), "Authentication failed: the access key does not match");
        assert_eq!(
            host_status("다른 기기(laptop)가 사용 중입니다 · 사용이 끝나면 자동으로 연결됩니다"),
            "Another device (laptop) is using it · connects automatically when it is free"
        );
        assert_eq!(
            host_status("모니터가 꺼져 있거나 연결되어 있지 않아서 가상 모니터를 켜는 중입니다"),
            "The remote device has no monitor on · turning on a virtual one"
        );
        assert_eq!(
            host_status("모니터가 꺼져 있거나 연결되어 있지 않아서 화면을 보낼 수 없습니다 · 모니터를 켜면 이어집니다"),
            "The remote device has no monitor on, so there is no picture · continues when a monitor is turned on"
        );
        assert_eq!(host_status("모르는 문장"), "모르는 문장");
        set("de");
        assert_eq!(monitor(2, 3), "Monitor 2/3");
        set("ko");
    }

    #[test]
    fn init_reads_state_dir() {
        let _g = SERIAL.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("miles-i18n-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ui-lang"), "ja\n").unwrap();
        init(None, &dir);
        assert_eq!(starting(), "起動中...");
        init(Some("fr"), &dir); // --lang 이 우선
        assert_eq!(starting(), "Démarrage...");
        init(Some("??"), &dir); // 모르는 --lang 이면 파일
        assert_eq!(starting(), "起動中...");
        let _ = std::fs::remove_dir_all(&dir);
        set("ko");
    }
}
