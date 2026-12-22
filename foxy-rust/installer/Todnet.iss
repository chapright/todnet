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
PrivilegesRequired=admin
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=Todnet-{#MyAppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible
ArchitecturesAllowed=x64compatible
AppMutex=Local\Todnet.SingleInstance.9f2c
; Authenticode: uncomment once a signing cert is configured in the release
; environment, e.g. SignTool=$CL$... (build-release.ps1 passes the cert).
;SignTool=signtool
CloseApplications=yes
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop icon"; GroupDescription: "Additional icons:"
Name: "autostart"; Description: "Start Todnet when Windows starts"; GroupDescription: "Startup:"

[Files]
Source: "..\dist\Todnet.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; \
    ValueName: "Todnet"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; \
    Flags: uninsdeletevalue; Tasks: autostart

[UninstallDelete]
Type: files; Name: "{app}\autostart-seeded.txt"

[Code]
// PLT-W-03: when the autostart task is ticked, drop a marker the app
// consumes on first run to seed its launch_at_startup setting (the
// settings file is the source of truth; the Run value alone left the
// in-app toggle showing OFF while autostart was on).
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('autostart') then
    SaveStringToFile(ExpandConstant('{app}\autostart-seeded.txt'), '1', False);
end;

// WebView2 is a runtime dependency. The app detects it at startup, but a
// clear installer error is better than an installed app that never appears.
const WebView2Key = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
const WebView2KeyWow64 = 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

// PLT-W-15: match the app's own gate exactly (win32.rs webview2_available):
// the EdgeUpdate client key must carry a real `pv` version value — a stub
// registration with an empty/placeholder pv passes a key-exists check but
// the app refuses to build the WebView, so the installer must refuse too.
function WebView2VersionOK(Root: Integer; Key: String): Boolean;
var
  Version: String;
begin
  Result :=
    RegQueryStringValue(Root, Key, 'pv', Version) and
    (Trim(Version) <> '') and
    (Trim(Version) <> '0.0.0.0');
end;

function WebView2Installed: Boolean;
begin
  Result :=
    WebView2VersionOK(HKLM, WebView2Key) or
    WebView2VersionOK(HKLM, WebView2KeyWow64) or
    WebView2VersionOK(HKCU, WebView2Key) or
    WebView2VersionOK(HKCU, WebView2KeyWow64);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  // Ask a running copy to quit gracefully (via its authenticated local
  // API) so its files can be replaced; CloseApplications remains the
  // fallback if it does not answer.
  if FileExists(ExpandConstant('{app}\{#MyAppExeName}')) then
  begin
    if Exec(ExpandConstant('{app}\{#MyAppExeName}'), '--quit', '', SW_HIDE,
            ewWaitUntilTerminated, ResultCode) then
      Sleep(1000);
  end;
  Result := '';
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  if not WebView2Installed then
  begin
    // Offer to open the download page instead of asking the user to type
    // a bare URL (offline/LTSC machines otherwise dead-end here).
    if MsgBox('Todnet needs the Microsoft WebView2 Runtime, which is not installed on this computer.' + #13#10 + #13#10 +
              'Open the Microsoft WebView2 download page now?' + #13#10 +
              '(Install it, then run this installer again. If this computer is offline, copy the installer to a machine with network access.)',
              mbError, MB_YESNO) = IDYES then
      ShellExec('open', 'https://developer.microsoft.com/microsoft-edge/webview2/', '', '', SW_SHOW, ewNoWait);
    Result := False;
  end;
end;

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Launch {#MyAppName}"; Flags: nowait postinstall skipifsilent
