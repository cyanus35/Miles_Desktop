; Miles Desktop — Windows 설치 프로그램 (Inno Setup 6)
;
; 직접 실행하지 말고 packaging\build-release.ps1 로 만든다 (버전·경로를 넘겨 줌):
;   ISCC.exe /DAppVersion=0.6.0 /DSourceDir=..\..\target\release /DOutputDir=..\..\release packaging\windows\Miles_Desktop.iss
;
; 하는 일
;  - C:\Program Files\Miles_Desktop 에 대시보드·공유·연결 프로그램을 설치
;  - (선택, 기본) install-autostart.ps1 로 공유 프로그램 자동 실행 + 방화벽 규칙 등록
;  - (선택) 전원 연결 시 절전 모드 끄기
;  - (선택) 모니터가 없을 때 쓸 가상 모니터 드라이버 등록 (virtual-monitor 폴더)
;  - 시작 메뉴·바탕화면 바로가기, '앱 및 기능' 의 제거 항목
; 업데이트: 같은 설치 프로그램의 새 버전을 실행하면 실행 중인 프로그램을 닫고 덮어쓴다 (접속 키·설정 유지).
; 제거: 자동 실행·방화벽 규칙·가상 모니터 드라이버를 지우고 설치 폴더(접속 키 설정 파일 포함)를 지운다.

#ifndef AppVersion
  #error "AppVersion 을 넘겨 주세요: /DAppVersion=x.y.z"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\release"
#endif
#ifndef RepoUrl
  #define RepoUrl "https://github.com/cyanus35/Miles_Desktop"
#endif

[Setup]
AppId={{20F7D5A1-F00B-4363-8D67-02C6526E75CB}
AppName=Miles Desktop
AppVersion={#AppVersion}
AppVerName=Miles Desktop {#AppVersion}
AppPublisher=Miles Desktop
AppPublisherURL={#RepoUrl}
AppSupportURL={#RepoUrl}/issues
AppUpdatesURL={#RepoUrl}/releases
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Miles Desktop
DefaultDirName={autopf}\Miles_Desktop
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename=Miles_Desktop-{#AppVersion}-windows-x64-setup
SetupIconFile=..\..\Miles_Desktop.ico
UninstallDisplayIcon={app}\Miles_Desktop.exe
UninstallDisplayName=Miles Desktop
LicenseFile=..\..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=auto
CloseApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"

[CustomMessages]
english.TaskSharing=Let other devices control this PC (start the sharing service at sign-in, add a firewall rule)
korean.TaskSharing=다른 기기에서 이 PC를 사용할 수 있게 하기 (로그인 시 공유 프로그램 자동 실행, 방화벽 규칙 추가)
japanese.TaskSharing=ほかのデバイスからこの PC を操作できるようにする（サインイン時に共有プログラムを自動起動、ファイアウォール規則を追加）
russian.TaskSharing=Разрешить другим устройствам управлять этим ПК (автозапуск службы доступа при входе, правило брандмауэра)
spanish.TaskSharing=Permitir que otros equipos controlen este PC (iniciar el uso compartido al iniciar sesión, regla de firewall)
german.TaskSharing=Anderen Geräten die Steuerung dieses PCs erlauben (Freigabe bei der Anmeldung starten, Firewall-Regel hinzufügen)
french.TaskSharing=Autoriser d'autres appareils à contrôler ce PC (démarrer le partage à l'ouverture de session, règle de pare-feu)
english.TaskNoSleep=Do not sleep while plugged in (so remote sessions are not interrupted)
korean.TaskNoSleep=전원이 연결되어 있으면 절전 모드로 들어가지 않기 (원격 사용 중 끊기지 않도록)
japanese.TaskNoSleep=電源接続中はスリープしない（リモート使用中に切断されないように）
russian.TaskNoSleep=Не переходить в спящий режим при питании от сети (чтобы удалённый сеанс не прерывался)
spanish.TaskNoSleep=No suspender mientras esté conectado a la corriente (para no cortar las sesiones remotas)
german.TaskNoSleep=Im Netzbetrieb nicht in den Energiesparmodus wechseln (damit Fernsitzungen nicht abbrechen)
french.TaskNoSleep=Ne pas mettre en veille sur secteur (pour ne pas interrompre les sessions à distance)
english.TaskVirtualMonitor=Keep this PC usable even when its monitor is off or unplugged (installs a virtual monitor driver)
korean.TaskVirtualMonitor=모니터가 꺼져 있거나 연결되어 있지 않아도 이 PC를 쓸 수 있게 하기 (가상 모니터 드라이버 설치)
japanese.TaskVirtualMonitor=モニターがオフや未接続でもこの PC を使えるようにする（仮想モニターのドライバーをインストール）
russian.TaskVirtualMonitor=Работать с этим ПК, даже если монитор выключен или не подключён (установка драйвера виртуального монитора)
spanish.TaskVirtualMonitor=Poder usar este PC aunque el monitor esté apagado o desconectado (instala un controlador de monitor virtual)
german.TaskVirtualMonitor=Diesen PC auch bei ausgeschaltetem oder fehlendem Monitor nutzen (installiert einen Treiber für einen virtuellen Monitor)
french.TaskVirtualMonitor=Pouvoir utiliser ce PC même si le moniteur est éteint ou débranché (installe un pilote de moniteur virtuel)
english.StatusVirtualMonitor=Setting up the virtual monitor... (the screen may flicker for a moment)
korean.StatusVirtualMonitor=가상 모니터를 준비하는 중... (화면이 잠깐 깜빡일 수 있습니다)
japanese.StatusVirtualMonitor=仮想モニターを準備しています...（画面が一瞬ちらつくことがあります）
russian.StatusVirtualMonitor=Настройка виртуального монитора... (экран может ненадолго мигнуть)
spanish.StatusVirtualMonitor=Preparando el monitor virtual... (la pantalla puede parpadear un momento)
german.StatusVirtualMonitor=Virtueller Monitor wird eingerichtet... (der Bildschirm kann kurz flackern)
french.StatusVirtualMonitor=Préparation du moniteur virtuel... (l'écran peut clignoter un instant)
english.VirtualMonitorFailed=The virtual monitor could not be set up. Everything else works, but this PC cannot be used remotely while its monitor is off. To try again, run this installer once more.
korean.VirtualMonitorFailed=가상 모니터를 준비하지 못했습니다. 다른 기능은 그대로 쓸 수 있지만, 모니터가 꺼져 있을 때는 이 PC의 화면이 보이지 않습니다. 다시 해 보려면 이 설치 프로그램을 한 번 더 실행하세요.
japanese.VirtualMonitorFailed=仮想モニターを準備できませんでした。ほかの機能はそのまま使えますが、モニターがオフのときはこの PC の画面が表示されません。もう一度試すには、このインストーラーを再実行してください。
russian.VirtualMonitorFailed=Не удалось настроить виртуальный монитор. Всё остальное работает, но пока монитор выключен, экран этого ПК не будет виден. Чтобы попробовать снова, запустите этот установщик ещё раз.
spanish.VirtualMonitorFailed=No se pudo preparar el monitor virtual. Todo lo demás funciona, pero la pantalla de este PC no se verá mientras el monitor esté apagado. Para volver a intentarlo, ejecute este instalador otra vez.
german.VirtualMonitorFailed=Der virtuelle Monitor konnte nicht eingerichtet werden. Alles andere funktioniert, aber der Bildschirm dieses PCs ist nicht zu sehen, solange der Monitor ausgeschaltet ist. Führen Sie dieses Installationsprogramm erneut aus, um es noch einmal zu versuchen.
french.VirtualMonitorFailed=Le moniteur virtuel n'a pas pu être préparé. Tout le reste fonctionne, mais l'écran de ce PC ne sera pas visible tant que le moniteur est éteint. Pour réessayer, relancez ce programme d'installation.
english.StatusSharing=Registering the sharing service...
korean.StatusSharing=공유 프로그램을 등록하는 중...
japanese.StatusSharing=共有プログラムを登録しています...
russian.StatusSharing=Регистрация службы доступа...
spanish.StatusSharing=Registrando el servicio de uso compartido...
german.StatusSharing=Freigabedienst wird registriert...
french.StatusSharing=Enregistrement du service de partage...
english.GroupOptions=Options:
korean.GroupOptions=옵션:
japanese.GroupOptions=オプション:
russian.GroupOptions=Параметры:
spanish.GroupOptions=Opciones:
german.GroupOptions=Optionen:
french.GroupOptions=Options :

[Tasks]
Name: "sharing"; Description: "{cm:TaskSharing}"; GroupDescription: "{cm:GroupOptions}"
Name: "nosleep"; Description: "{cm:TaskNoSleep}"; GroupDescription: "{cm:GroupOptions}"; Flags: unchecked
; 드라이버가 x64 용이라 ARM PC 에서는 보이지 않는다
Name: "virtualmonitor"; Description: "{cm:TaskVirtualMonitor}"; GroupDescription: "{cm:GroupOptions}"; Flags: unchecked; Check: not IsArm64
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceDir}\Miles_Desktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Miles_Desktop_Host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Miles_Desktop_Client.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\install-autostart.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\uninstall-autostart.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "virtual-monitor\MttVDD.*"; DestDir: "{app}\virtual-monitor"; Flags: ignoreversion; Tasks: virtualmonitor

[InstallDelete]
; 예전 수동 설치(install-autostart.ps1)가 만든 사용자별 바로가기: 설치 프로그램이 만든 것과 겹치지 않게
Type: files; Name: "{userdesktop}\Miles Desktop.lnk"
Type: files; Name: "{userprograms}\Miles Desktop.lnk"

[Icons]
Name: "{autoprograms}\Miles Desktop"; Filename: "{app}\Miles_Desktop.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Miles Desktop"; Filename: "{app}\Miles_Desktop.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; \
  Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\install-autostart.ps1"" -NoShortcuts"; \
  StatusMsg: "{cm:StatusSharing}"; Flags: runhidden waituntilterminated; Tasks: sharing and not nosleep
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; \
  Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\install-autostart.ps1"" -NoShortcuts -NoSleep"; \
  StatusMsg: "{cm:StatusSharing}"; Flags: runhidden waituntilterminated; Tasks: sharing and nosleep
Filename: "{app}\Miles_Desktop.exe"; Description: "{cm:LaunchProgram,Miles Desktop}"; \
  Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; \
  Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\uninstall-autostart.ps1"""; \
  Flags: runhidden waituntilterminated; RunOnceId: "RemoveAutostart"
Filename: "{app}\Miles_Desktop_Host.exe"; Parameters: "--virtual-monitor remove"; \
  Flags: runhidden waituntilterminated skipifdoesntexist; RunOnceId: "RemoveVirtualMonitor"

[UninstallDelete]
; 설치 뒤에 생긴 파일: 설정(접속 키), 로그, 자동 실행 래퍼
Type: filesandordirs; Name: "{app}"

[Code]
// 덮어쓰기 전에 실행 중인 프로그램을 닫는다 (공유 프로그램은 관리자 권한 작업으로 실행 중일 수 있음)
procedure StopRunning();
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\schtasks.exe'), '/End /TN "Miles Desktop Host"', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM Miles_Desktop_Host.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM Miles_Desktop.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM Miles_Desktop_Client.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(800);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunning();
  Result := '';
end;

// 가상 모니터 드라이버를 등록한다. 고르지 않았으면 전에 등록해 둔 것을 지운다
procedure CurStepChanged(CurStep: TSetupStep);
var
  Host, Dir, Args, Why: String;
  Code: Integer;
  Output: TExecOutput;
begin
  if CurStep <> ssPostInstall then
    exit;
  Host := ExpandConstant('{app}\Miles_Desktop_Host.exe');
  Dir := ExpandConstant('{app}\virtual-monitor');
  if WizardIsTaskSelected('virtualmonitor') then
  begin
    WizardForm.StatusLabel.Caption := CustomMessage('StatusVirtualMonitor');
    Args := '--virtual-monitor install';
    if WizardSilent then
      Args := Args + ' quiet';
    if not ExecAndCaptureOutput(Host, Args, '', SW_HIDE, ewWaitUntilTerminated, Code, Output) or (Code <> 0) then
    begin
      Why := StringJoin(#13#10, Output.StdErr);
      Log('virtual monitor: ' + IntToStr(Code) + ' ' + Why);
      if not WizardSilent then
        MsgBox(CustomMessage('VirtualMonitorFailed') + #13#10#13#10 + Why, mbInformation, MB_OK);
    end;
  end
  else if DirExists(Dir) then
  begin
    Exec(Host, '--virtual-monitor remove', '', SW_HIDE, ewWaitUntilTerminated, Code);
    DelTree(Dir, True, True, True);
  end;
end;
