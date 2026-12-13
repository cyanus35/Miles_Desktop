# Miles Desktop 호스트 자동 실행 해제 (관리자 PowerShell 에서 실행)
#   powershell -ExecutionPolicy Bypass -File .\uninstall-autostart.ps1

$TaskName = 'Miles Desktop Host'
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host '관리자 권한이 필요합니다. PowerShell 을 "관리자 권한으로 실행" 한 뒤 다시 실행하세요.' -ForegroundColor Red
    exit 1
}

if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    Write-Host "작업 스케줄러 작업 '$TaskName' 삭제" -ForegroundColor Green
}
Get-Process Miles_Desktop_Host -ErrorAction SilentlyContinue | Stop-Process -Force
Get-NetFirewallRule -DisplayName 'Miles Desktop Host' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
Write-Host '방화벽 규칙 삭제 완료' -ForegroundColor Green
Get-Process Miles_Desktop, Miles_Desktop_Client -ErrorAction SilentlyContinue | Stop-Process -Force
foreach ($folder in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
    Remove-Item (Join-Path $folder 'Miles Desktop.lnk') -ErrorAction SilentlyContinue
}
Write-Host "바로가기 'Miles Desktop' 삭제 완료" -ForegroundColor Green
