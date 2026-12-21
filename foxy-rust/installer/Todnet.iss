; Todnet installer (Inno Setup)
; Build: iscc /DMyAppVersion=1.0.0 installer\Todnet.iss
; (tools\build-release.ps1 does this for you)

#ifndef MyAppVersion
  #error "MyAppVersion must be passed via /DMyAppVersion=..."
#endif
#define MyAppName "Todnet"
#define MyAppPublisher "Todnet (unofficial)"
#define MyAppExeName "Todnet.exe"

[Setup]
AppId={{8E2B4A1C-3F7D-4E2A-9C1B-1A2B3C4D5E6F}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\Todnet
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=Todnet-{#MyAppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible
ArchitecturesAllowed=x64compatible
CloseApplications=yes
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop icon"; GroupDescription: "Additional icons:"
Name: "autostart"; Description: "Start Todnet when Windows starts"; GroupDescription: "Startup:"

[Files]
Source: "..\dist\Todnet.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\ui\icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; \
    ValueName: "Todnet"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; \
    Flags: uninsdeletevalue; Tasks: autostart
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; \
    ValueName: "Todnet"; Flags: uninsdeletevalue

[Code]
// WebView2 is a runtime dependency. The app detects it at startup, but a
// clear installer error is better than an installed app that never appears.
const WebView2Key = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
const WebView2KeyWow64 = 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

function WebView2Installed: Boolean;
begin
  Result :=
    RegKeyExists(HKLM, WebView2Key) or
    RegKeyExists(HKLM, WebView2KeyWow64) or
    RegKeyExists(HKCU, WebView2Key) or
    RegKeyExists(HKCU, WebView2KeyWow64);
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  if not WebView2Installed then
  begin
    MsgBox('Todnet needs the Microsoft WebView2 Runtime, which is not installed on this computer.' + #13#10 +
           'Download "WebView2 Runtime" from:' + #13#10 +
           'https://developer.microsoft.com/microsoft-edge/webview2/' + #13#10 +
           'Install it, then run this installer again.', mbError, MB_OK);
    Result := False;
  end;
end;

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Launch {#MyAppName}"; Flags: nowait postinstall skipifsilent
