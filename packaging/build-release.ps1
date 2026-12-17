# Miles Desktop — Windows 릴리스 파일 만들기
#
#   powershell -ExecutionPolicy Bypass -File packaging\build-release.ps1 [-SkipBuild] [-RepoUrl https://github.com/OWNER/REPO]
#
# 결과 (release\ 폴더):
#   Miles_Desktop-<버전>-windows-x64-setup.exe     설치 버전 (Inno Setup 6 필요: winget install JRSoftware.InnoSetup)
#   Miles_Desktop-<버전>-windows-x64-portable.zip   포터블 버전
#   SHA256SUMS.txt
# 빌드에는 Rust 와 NASM(winget install NASM.NASM, OpenH264 가속)이 필요하다.

param(
    [switch]$SkipBuild,
    [string]$RepoUrl = 'https://github.com/cyanus35/Miles_Desktop'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw 'Cargo.toml 에서 버전을 찾을 수 없습니다' }
Write-Host "Miles Desktop $version" -ForegroundColor Cyan

if (-not $SkipBuild) {
    if (-not (Get-Command nasm -ErrorAction SilentlyContinue)) {
        Write-Host '주의: NASM 이 PATH 에 없습니다. 인코딩이 약 3배 느린 빌드가 됩니다.' -ForegroundColor Yellow
    }
    # 실행 파일에 빌드한 PC 의 경로(사용자 폴더 등)가 남지 않게 바꿔 넣는다
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=src") -join [char]0x1f
    cargo build --release -p miles-panel -p miles-host -p miles-client
    if ($LASTEXITCODE -ne 0) { throw 'cargo build 실패' }
}
$bin = Join-Path $root 'target\release'
$exes = 'Miles_Desktop.exe', 'Miles_Desktop_Host.exe', 'Miles_Desktop_Client.exe'
foreach ($e in $exes) { if (-not (Test-Path (Join-Path $bin $e))) { throw "$e 가 없습니다 ($bin)" } }

$out = Join-Path $root 'release'
New-Item -ItemType Directory -Force $out | Out-Null
$setupName = "Miles_Desktop-$version-windows-x64-setup.exe"
$zipName = "Miles_Desktop-$version-windows-x64-portable.zip"
Remove-Item (Join-Path $out $setupName), (Join-Path $out $zipName), (Join-Path $out 'SHA256SUMS.txt') -ErrorAction SilentlyContinue

# 1) 설치 버전
$iscc = @(
    (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
    (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
    (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 (ISCC.exe) 를 찾을 수 없습니다: winget install JRSoftware.InnoSetup' }
& $iscc /Q "/DAppVersion=$version" "/DSourceDir=$bin" "/DOutputDir=$out" "/DRepoUrl=$RepoUrl" (Join-Path $root 'packaging\windows\Miles_Desktop.iss')
if ($LASTEXITCODE -ne 0) { throw 'ISCC 실패' }

# 2) 포터블 버전
$stage = Join-Path $out "stage\Miles_Desktop-$version-portable"
Remove-Item (Join-Path $out 'stage') -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($e in $exes) { Copy-Item (Join-Path $bin $e) $stage }
Copy-Item (Join-Path $root 'install-autostart.ps1'), (Join-Path $root 'uninstall-autostart.ps1') $stage
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $stage 'LICENSE.txt')
Copy-Item (Join-Path $root 'THIRD-PARTY.txt') $stage
Copy-Item (Join-Path $root 'packaging\windows\PORTABLE.txt') (Join-Path $stage 'README.txt')
Compress-Archive -Path $stage -DestinationPath (Join-Path $out $zipName) -CompressionLevel Optimal
Remove-Item (Join-Path $out 'stage') -Recurse -Force

# 3) 체크섬
$sums = foreach ($f in $setupName, $zipName) {
    '{0}  {1}' -f (Get-FileHash (Join-Path $out $f) -Algorithm SHA256).Hash.ToLower(), $f
}
# LF 줄바꿈: Linux/macOS 의 sha256sum -c 로도 확인할 수 있게
[IO.File]::WriteAllText((Join-Path $out 'SHA256SUMS.txt'), (($sums -join "`n") + "`n"))
Get-ChildItem $out -File | Format-Table Name, Length -AutoSize
$sums
