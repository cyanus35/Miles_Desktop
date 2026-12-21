# Miles Desktop 호스트 자동 실행 등록 (Windows)
#
# 관리자 PowerShell 에서 Miles_Desktop_Host.exe 가 있는 폴더로 이동한 뒤 실행:
#   powershell -ExecutionPolicy Bypass -File .\install-autostart.ps1
#
# 하는 일:
#  1) 로그인할 때 Miles_Desktop_Host.exe 를 '관리자 권한'으로 자동 실행하는 작업 스케줄러 작업 등록
#     (관리자 권한이어야 관리자 PowerShell, 작업 관리자 등에도 키보드/마우스가 전달됨)
#  2) Windows 방화벽에 Miles_Desktop_Host.exe 수신 허용 규칙 추가 (Tailscale 주소 + 같은 LAN 만)
#  3) 바탕화면·시작 메뉴에 'Miles Desktop' 바로가기
#     (이 기기 공유 켜기/끄기·접속 상태, 그리고 다른 기기에 연결하기)
#  4) 예전 이름(RemoteDesk) 버전이 설치돼 있으면 정리하고, 접속 키와 공유 켜짐/꺼짐 상태를 이어받음
#
# 같은 폴더에 함께 있어야 하는 파일:
#   Miles_Desktop.exe (대시보드), Miles_Desktop_Host.exe (공유), Miles_Desktop_Client.exe (다른 기기에 연결)
#
# 옵션:
#   -Visible     콘솔 창을 보이게 실행 (기본: 숨김, 로그는 Miles_Desktop_Host.log 에 기록)
#   -NoSleep     전원 연결 시 절전 모드 진입 안 함 (원격 접속 중 PC 가 잠들지 않도록)
#   -AnyAddress  방화벽에서 모든 주소의 접속 허용 (포트 포워딩으로 쓸 때만)
#   -NoShortcuts 바로가기를 만들지 않음 (설치 프로그램이 직접 만들 때)

param(
    [switch]$Visible,
    [switch]$NoSleep,
    [switch]$AnyAddress,
    [switch]$NoShortcuts
)

$ErrorActionPreference = 'Stop'
$TaskName = 'Miles Desktop Host'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host '관리자 권한이 필요합니다. PowerShell 을 "관리자 권한으로 실행" 한 뒤 다시 실행하세요.' -ForegroundColor Red
    exit 1
}

$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$exe = Join-Path $dir 'Miles_Desktop_Host.exe'
if (-not (Test-Path $exe)) {
    Write-Host "Miles_Desktop_Host.exe 를 찾을 수 없습니다: $exe" -ForegroundColor Red
    Write-Host '이 스크립트를 Miles_Desktop_Host.exe 와 같은 폴더에 두고 실행하세요.'
    exit 1
}

foreach ($f in @('Miles_Desktop.exe', 'Miles_Desktop_Client.exe')) {
    if (-not (Test-Path (Join-Path $dir $f))) {
        Write-Host "주의: $f 가 없습니다. 이 기기에서 다른 기기에 연결하는 기능은 쓸 수 없습니다." -ForegroundColor Yellow
    }
}

# ── 예전 이름(RemoteDesk) 버전이 있으면 정리하고 접속 키·상태를 이어받는다 ──
$oldDir = Join-Path $env:ProgramFiles 'RemoteDesk'
$oldTask = 'RemoteDesk Host'
if (Get-ScheduledTask -TaskName $oldTask -ErrorAction SilentlyContinue) {
    Stop-ScheduledTask -TaskName $oldTask -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $oldTask -Confirm:$false
    Write-Host "예전 버전 작업 '$oldTask' 삭제" -ForegroundColor Green
}
Get-Process rd-host, rd-client, RemoteDesk -ErrorAction SilentlyContinue | Stop-Process -Force
Get-Process rd-host, rd-client, RemoteDesk -ErrorAction SilentlyContinue | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
Get-NetFirewallRule -DisplayName 'RemoteDesk Host' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
foreach ($folder in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
    foreach ($n in @('RemoteDesk.lnk', 'RemoteDesk 제어판.lnk')) { Remove-Item (Join-Path $folder $n) -ErrorAction SilentlyContinue }
}

# 접속 키: 예전 설정이 있으면 그대로 가져온다 (다른 기기에 저장된 키가 계속 맞도록)
$conf = Join-Path $dir 'Miles_Desktop_Host.conf'
if (-not (Test-Path $conf)) {
    foreach ($old in @((Join-Path $dir 'rd-host.conf'), (Join-Path $oldDir 'rd-host.conf'))) {
        if (Test-Path $old) {
            Copy-Item $old $conf
            Write-Host "예전 설정(접속 키)을 가져왔습니다: $old" -ForegroundColor Green
            break
        }
    }
}
# 설정 파일/접속 키가 없으면 새로 만든다
if (-not (Test-Path $conf)) {
    & $exe --new-key
}

# 대시보드 상태(공유 꺼짐 여부, 저장된 기기)를 이어받는다
$oldState = Join-Path $env:LOCALAPPDATA 'RemoteDesk'
$newState = Join-Path $env:LOCALAPPDATA 'Miles_Desktop'
if (Test-Path $oldState) {
    New-Item -ItemType Directory -Force $newState | Out-Null
    foreach ($f in @('host-disabled', 'devices.json')) {
        $src = Join-Path $oldState $f
        if ((Test-Path $src) -and -not (Test-Path (Join-Path $newState $f))) { Copy-Item $src $newState }
    }
    Remove-Item $oldState -Recurse -Force -ErrorAction SilentlyContinue
}

# 예전 프로그램 파일 삭제
try {
    if ((Test-Path $oldDir) -and ((Resolve-Path $oldDir).Path -ne (Resolve-Path $dir).Path)) {
        Remove-Item $oldDir -Recurse -Force
        Write-Host "예전 버전 폴더 삭제: $oldDir" -ForegroundColor Green
    }
    foreach ($f in @('RemoteDesk.exe', 'rd-host.exe', 'rd-client.exe', 'rd-host-hidden.cmd', 'rd-host.conf', 'RemoteDesk-Panel.ps1')) {
        Remove-Item (Join-Path $dir $f) -ErrorAction SilentlyContinue
    }
} catch {
    Write-Host "예전 버전 파일 일부를 지우지 못했습니다 (나중에 직접 지워도 됩니다): $($_.Exception.Message)" -ForegroundColor Yellow
}

# 실행 중인 호스트를 먼저 멈춘다 (아래에서 바꾸는 실행용 .cmd 를 cmd 가 읽고 있지 않도록)
Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
Get-Process Miles_Desktop_Host -ErrorAction SilentlyContinue | Stop-Process -Force
Get-Process Miles_Desktop_Host -ErrorAction SilentlyContinue | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

# 작업 스케줄러: 현재 사용자 로그인 시, 가장 높은 권한으로
if ($Visible) {
    $action = New-ScheduledTaskAction -Execute $exe -WorkingDirectory $dir
} else {
    $runner = Join-Path $dir 'Miles_Desktop_Host-hidden.cmd'
    # 시작할 때 로그가 4MB 를 넘으면 .old.log 로 넘긴다 (로그가 끝없이 커지지 않도록)
    # 비정상 종료되면 10초 뒤에 다시 시작한다 (작업 스케줄러의 '실패하면 다시 시작'은 이 경우에 동작하지 않는다)
    #   0 = 스스로 끝남, 1 = 설정 오류 또는 작업 관리자·설치 프로그램이 끝냄, -1 = PowerShell 이 끝냄: 다시 시작하지 않음
    $cmd = "@echo off`r`ncd /d `"%~dp0`"`r`n" +
        "for %%F in (`"%~dp0Miles_Desktop_Host.log`") do if %%~zF GTR 4000000 move /y `"%%~fF`" `"%~dp0Miles_Desktop_Host.old.log`" >nul`r`n" +
        "`"%~dp0Miles_Desktop_Host.exe`" >> `"%~dp0Miles_Desktop_Host.log`" 2>&1`r`n" +
        "set rc=%ERRORLEVEL%`r`n" +
        "for %%C in (0 1 -1) do if %rc% EQU %%C exit /b %rc%`r`n" +
        "echo Miles_Desktop_Host stopped unexpectedly (%rc%). Starting it again in 10 seconds. >> `"%~dp0Miles_Desktop_Host.log`"`r`n" +
        "ping -n 11 127.0.0.1 >nul`r`n" +
        "`"%~f0`"`r`n"
    [IO.File]::WriteAllText($runner, $cmd, [Text.Encoding]::ASCII)
    $action = New-ScheduledTaskAction -Execute 'conhost.exe' -Argument "--headless cmd.exe /c `"$runner`"" -WorkingDirectory $dir
}
$user = "$env:USERDOMAIN\$env:USERNAME"
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew
$taskPrincipal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Highest
Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings `
    -Principal $taskPrincipal -Force | Out-Null
Write-Host "작업 스케줄러 등록: '$TaskName' (로그인 시 관리자 권한으로 자동 실행)" -ForegroundColor Green

# 방화벽
$port = 47800
$m = Select-String -Path $conf -Pattern '^\s*listen\s*=\s*.*:(\d+)\s*$' -ErrorAction SilentlyContinue | Select-Object -First 1
if ($m) { $port = [int]$m.Matches[0].Groups[1].Value }
Get-NetFirewallRule -DisplayName 'Miles Desktop Host' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
$remote = if ($AnyAddress) { 'Any' } else { @('100.64.0.0/10', 'LocalSubnet') }
New-NetFirewallRule -DisplayName 'Miles Desktop Host' -Direction Inbound -Action Allow -Protocol TCP `
    -LocalPort $port -Program $exe -RemoteAddress $remote -Profile Any | Out-Null
Write-Host "방화벽 규칙 추가: TCP $port (허용 주소: $($remote -join ', '))" -ForegroundColor Green

# 대시보드 바로가기 (바탕화면 + 시작 메뉴)
$dash = Join-Path $dir 'Miles_Desktop.exe'
if ((Test-Path $dash) -and -not $NoShortcuts) {
    $wsh = New-Object -ComObject WScript.Shell
    foreach ($folder in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
        $lnk = $wsh.CreateShortcut((Join-Path $folder 'Miles Desktop.lnk'))
        $lnk.TargetPath = $dash
        $lnk.WorkingDirectory = $dir
        $lnk.IconLocation = "$dash,0"
        $lnk.Description = 'Miles Desktop: 이 기기 공유와 다른 기기에 연결'
        $lnk.Save()
    }
    Write-Host "바로가기 추가: 바탕화면·시작 메뉴의 'Miles Desktop'" -ForegroundColor Green
}

if ($NoSleep) {
    powercfg /change standby-timeout-ac 0
    powercfg /change hibernate-timeout-ac 0
    Write-Host '전원 연결 시 절전/최대 절전 모드를 끔' -ForegroundColor Green
}

# 지금 바로 시작
Start-ScheduledTask -TaskName $TaskName
Write-Host ''
Write-Host '지금 실행했습니다. 접속 키는 Miles_Desktop_Host.conf 의 key 값입니다:' -ForegroundColor Cyan
Select-String -Path $conf -Pattern '^\s*key\s*=' | ForEach-Object { '  ' + $_.Line.Trim() }
Write-Host ''
Write-Host "공유 켜기/끄기, 다른 기기에 연결: 바탕화면의 'Miles Desktop'"
Write-Host '해제하려면: powershell -ExecutionPolicy Bypass -File .\uninstall-autostart.ps1'
