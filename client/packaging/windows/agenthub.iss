; Per-user installer for the AgentHub Windows app (Inno Setup 6). Needs no administrator rights: it installs into
; %LOCALAPPDATA%\Programs\AgentHub, adds a Start menu entry for this user only, and registers its uninstaller under
; HKEY_CURRENT_USER. It adds nothing that starts with Windows; starting at sign-in is a setting in the app, off by default.
;
;   iscc /DAppVersion=0.1.0 /DSourceExe=<path to agenthub.exe> /DOutputDir=<folder> client\packaging\windows\agenthub.iss

#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef SourceExe
  #error Pass /DSourceExe=<path to agenthub.exe>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

[Setup]
; The id ties upgrades and the uninstaller together; never change it.
AppId={{6F0B7B53-4C1E-4C8B-9E0A-3F7D2A6C9E41}
AppName=AgentHub
AppVersion={#AppVersion}
AppPublisher=AgentHub
DefaultDirName={localappdata}\Programs\AgentHub
DefaultGroupName=AgentHub
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 version 2004, the oldest release the app supports.
MinVersion=10.0.19041
OutputDir={#OutputDir}
OutputBaseFilename=AgentHub-{#AppVersion}-windows-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\agenthub.exe
UninstallDisplayName=AgentHub
; The app keeps running in the notification area after its window closes; close it before replacing its files.
CloseApplications=yes
RestartApplications=no

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "agenthub.exe"; Flags: ignoreversion

[Icons]
; The same id as the app's notifications (crates/desktop/src/shell/notify/windows.rs), so Windows groups them with it.
Name: "{userprograms}\AgentHub"; Filename: "{app}\agenthub.exe"; AppUserModelID: "AgentHub.Desktop"

[Registry]
; The app writes this at every start so Windows shows its notifications; written here too, so the uninstaller owns it.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\AgentHub.Desktop"; ValueType: string; ValueName: "DisplayName"; ValueData: "AgentHub"; Flags: uninsdeletekey

[Run]
Filename: "{app}\agenthub.exe"; Description: "Open AgentHub"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; The app's own "start at sign-in" setting writes this value; leave nothing behind that would start a deleted program.
Filename: "{sys}\reg.exe"; Parameters: "delete ""HKCU\Software\Microsoft\Windows\CurrentVersion\Run"" /v AgentHub /f"; Flags: runhidden; RunOnceId: "RemoveAutostart"
