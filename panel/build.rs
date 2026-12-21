fn main() {
    // 아이콘·버전 정보는 Windows 실행 파일에만 넣는다 (빌드하는 컴퓨터가 아니라 대상 OS 기준)
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=app.rc");
        println!("cargo:rerun-if-changed=Miles_Desktop.ico");
        // 버전은 Cargo.toml 의 값을 그대로 쓴다 (0.6.1 → 0,6,1,0)
        let version = std::env::var("CARGO_PKG_VERSION").unwrap();
        let macros = [format!("APP_VERSION=\"{version}\""), format!("APP_VERSION_NUMBERS={},0", version.replace('.', ","))];
        embed_resource::compile("app.rc", macros).manifest_optional().unwrap();
    }
}
