// `soft` cfg: 소프트웨어 디코딩 경로를 넣을지.
// macOS 는 VideoToolbox 가 기본이라 soft-decode 기능을 켰을 때만, 그 밖의 OS 는 항상.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(soft)");
    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target != "macos" || std::env::var_os("CARGO_FEATURE_SOFT_DECODE").is_some() {
        println!("cargo::rustc-cfg=soft");
    }
    // Windows 실행 파일에 아이콘을 넣는다
    #[cfg(windows)]
    if target == "windows" {
        println!("cargo:rerun-if-changed=app.rc");
        println!("cargo:rerun-if-changed=../panel/Miles_Desktop.ico");
        embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
