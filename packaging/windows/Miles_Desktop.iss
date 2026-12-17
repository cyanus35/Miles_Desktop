; Miles Desktop — Windows 설치 프로그램 (Inno Setup 6)
;
; 직접 실행하지 말고 packaging\build-release.ps1 로 만든다 (버전·경로를 넘겨 줌):
;   ISCC.exe /DAppVersion=0.6.0 /DSourceDir=..\..\target\release /DOutputDir=..\..\release packaging\windows\Miles_Desktop.iss
;
; 하는 일
;  - C:\Program Files\Miles_Desktop 에 대시보드·공유·연결 프로그램을 설치
;  - (선택, 기본) install-autostart.ps1 로 공유 프로그램 자동 실행 + 방화벽 규칙 등록
;  - (선택) 전원 연결 시 절전 모드 끄기
;  - 시작 메뉴·바탕화면 바로가기, '앱 및 기능' 의 제거 항목
; 업데이트: 같은 설치 프로그램의 새 버전을 실행하면 실행 중인 프로그램을 닫고 덮어쓴다 (접속 키·설정 유지).
; 제거: 자동 실행·방화벽 규칙을 지우고 설치 폴더(접속 키 설정 파일 포함)를 지운다.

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
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceDir}\Miles_Desktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Miles_Desktop_Host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Miles_Desktop_Client.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\install-autostart.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\uninstall-autostart.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion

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
