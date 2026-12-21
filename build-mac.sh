#!/bin/bash
# Miles Desktop macOS 빌드 + 설치 스크립트
#
#   bash build-mac.sh              이 Mac 에 맞게 빌드해서 ~/Applications 에 설치
#   bash build-mac.sh --dist       배포용 zip 만들기 (Intel, Apple 실리콘 각각)
#   bash build-mac.sh --dist intel   배포용 zip, Intel 만
#   bash build-mac.sh --dist arm     배포용 zip, Apple 실리콘만
#
# 만들어지는 앱: Miles Desktop.app
#   Contents/MacOS/Miles_Desktop          대시보드 (이 기기 공유 / 다른 기기에 연결)
#   Contents/MacOS/Miles_Desktop_Client   원격 화면 창 (대시보드가 실행)
#   Contents/MacOS/Miles_Desktop_Host     이 기기 공유 (LaunchAgent local.milesdesktop.host 로 실행)
#
# 이 기기 공유에는 macOS 12.3 이상과 두 가지 권한이 필요합니다:
#   시스템 설정 → 개인정보 보호 및 보안 → 화면 및 시스템 오디오 녹음 / 손쉬운 사용
# 로컬 서명(ad-hoc)이라 다시 빌드하면 macOS 가 다른 프로그램으로 보고 권한을 다시 물을 수 있습니다.

set -e
cd "$(dirname "$0")"

MODE=install
ARCHS=""
if [ "$1" = "--dist" ]; then
    MODE=dist
    case "$2" in
        intel) ARCHS="x86_64" ;;
        arm)   ARCHS="aarch64" ;;
        ""|both) ARCHS="x86_64 aarch64" ;;
        *) echo "알 수 없는 아키텍처: $2 (intel, arm 중 하나)"; exit 1 ;;
    esac
fi

if ! xcode-select -p >/dev/null 2>&1; then
    echo "▶ Xcode 명령줄 도구가 필요합니다."
    echo "  설치 창이 뜨면 '설치'를 누르고, 설치가 끝나면 이 스크립트를 다시 실행하세요."
    xcode-select --install || true
    exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    else
        echo "▶ Rust 를 설치합니다 (rustup, 사용자 폴더에만 설치됨)..."
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
fi

VERSION=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$VERSION" ] || VERSION=0.0.0
HOST_ARCH=$(uname -m)
[ "$HOST_ARCH" = "arm64" ] && HOST_ARCH=aarch64
[ -n "$ARCHS" ] || ARCHS="$HOST_ARCH"

# make_app <아키텍처> <앱 경로>
make_app() {
    local arch="$1" app="$2" target="$1-apple-darwin" out
    if [ "$arch" = "$HOST_ARCH" ]; then
        out=target/release
        echo "▶ 빌드 중 ($arch)... (처음 한 번은 몇 분 걸립니다)"
        cargo build --release -p miles-panel -p miles-client -p miles-host
    else
        out=target/$target/release
        echo "▶ 빌드 중 ($arch, 교차 빌드)..."
        rustup target add "$target" >/dev/null
        cargo build --release -p miles-panel -p miles-client -p miles-host --target "$target"
    fi

    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$out/Miles_Desktop" "$app/Contents/MacOS/Miles_Desktop"
    cp "$out/Miles_Desktop_Client" "$app/Contents/MacOS/Miles_Desktop_Client"
    cp "$out/Miles_Desktop_Host" "$app/Contents/MacOS/Miles_Desktop_Host"
    cp panel/Miles_Desktop.icns "$app/Contents/Resources/Miles_Desktop.icns"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Miles Desktop</string>
    <key>CFBundleDisplayName</key>
    <string>Miles Desktop</string>
    <key>CFBundleIdentifier</key>
    <string>local.milesdesktop.app</string>
    <key>CFBundleExecutable</key>
    <string>Miles_Desktop</string>
    <key>CFBundleIconFile</key>
    <string>Miles_Desktop</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>내 다른 기기에 연결하고, 다른 기기의 접속을 받기 위해 필요합니다.</string>
</dict>
</plist>
PLIST
    # 로컬 서명 (macOS 권한이 앱을 일관되게 인식하도록. 개발자 인증서 서명/공증은 아님)
    # 호스트는 고정 식별자로 먼저 서명한다 (권한 목록에 같은 이름으로 보이도록)
    codesign --force --sign - --identifier local.milesdesktop.host "$app/Contents/MacOS/Miles_Desktop_Host" >/dev/null 2>&1 || true
    codesign --force --sign - --identifier local.milesdesktop.client "$app/Contents/MacOS/Miles_Desktop_Client" >/dev/null 2>&1 || true
    codesign --force --sign - "$app" >/dev/null 2>&1 || true
}

if [ "$MODE" = "install" ]; then
    APP="$HOME/Applications/Miles Desktop.app"
    AGENT="$HOME/Library/LaunchAgents/local.milesdesktop.host.plist"
    AGENT_TARGET="gui/$(id -u)/local.milesdesktop.host"
    # 실행 중인 호스트(LaunchAgent)를 멈춘다. 설치 후 다시 시작한다
    if [ -f "$AGENT" ]; then
        launchctl bootout "$AGENT_TARGET" 2>/dev/null || true
    fi
    # (이름이 16자를 넘는 프로그램은 pkill -x 로 찾지 못할 수 있어서 실행 경로로 찾는다)
    pkill -f "Contents/MacOS/Miles_Desktop_Host" 2>/dev/null || true
    # 실행 중인 이전 버전을 닫는다 (예전 이름 RemoteDesk 포함)
    pkill -f "Contents/MacOS/Miles_Desktop_Client" 2>/dev/null || true
    pkill -x Miles_Desktop 2>/dev/null || true
    pkill -x rd-client 2>/dev/null || true
    pkill -x RemoteDesk 2>/dev/null || true
    make_app "$HOST_ARCH" "$APP"
    # 예전 이름의 앱은 지운다 (접속 주소/키 설정 파일은 남겨 두고 새 앱이 가져간다)
    rm -rf "$HOME/Applications/RemoteDesk.app"
    # 공유를 켜 둔 적이 있으면 (LaunchAgent 가 있으면) 새 호스트로 다시 시작
    if [ -f "$AGENT" ]; then
        launchctl bootstrap "gui/$(id -u)" "$AGENT" 2>/dev/null || launchctl kickstart "$AGENT_TARGET" 2>/dev/null || true
        echo "▶ 이 기기 공유(호스트)를 다시 시작했습니다."
    fi
    echo
    echo "완료! ($APP)"
    echo "  실행: Launchpad/Spotlight 에서 'Miles Desktop' 또는  open \"$APP\""
    echo "  예전에 저장한 접속 주소/키(~/.config/remotedesk/client.conf)는 처음 실행할 때 저장된 기기로 가져옵니다."
    echo "  이 기기 공유: 대시보드의 '이 기기 공유' 스위치를 켜고, 시스템 설정에서"
    echo "    '화면 및 시스템 오디오 녹음'과 '손쉬운 사용'에 Miles Desktop(Miles_Desktop_Host)을 허용하세요."
    # Finder/Dock 이 예전 아이콘을 기억하지 않도록 앱 정보를 다시 등록
    touch "$APP"
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP" >/dev/null 2>&1 || true
    open "$APP" || true
else
    mkdir -p dist/mac
    for arch in $ARCHS; do
        label=$([ "$arch" = "x86_64" ] && echo Intel || echo AppleSilicon)
        stage="dist/mac/$label"
        rm -rf "$stage"
        mkdir -p "$stage"
        make_app "$arch" "$stage/Miles Desktop.app"
        zip_name="Miles_Desktop-$VERSION-macOS-$label.zip"
        rm -f "dist/mac/$zip_name"
        (cd "$stage" && ditto -c -k --keepParent "Miles Desktop.app" "../$zip_name")
        echo "▶ 만들었습니다: dist/mac/$zip_name"
    done
    echo
    echo "받는 사람은 zip 을 풀고 Miles Desktop.app 을 '응용 프로그램' 폴더로 옮긴 뒤,"
    echo "처음 열 때 경고가 나오면: 시스템 설정 → 개인정보 보호 및 보안 → '그래도 열기'."
fi
