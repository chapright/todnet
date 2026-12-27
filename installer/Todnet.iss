; Todnet installer (Inno Setup)
; Build: iscc /DMyAppVersion=<version from Cargo.toml> installer\Todnet.iss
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
; PLT-W-01: clean up the staged Wintun DLL on uninstall (user profile/data
; under %APPDATA%\Todnet is preserved across reinstalls).
Type: files; Name: "{commonappdata}\Todnet\wintun.dll"
Type: dirifempty; Name: "{commonappdata}\Todnet"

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

// PLT-W-16: wait for the old copy to actually exit instead of a fixed
// Sleep(1000). `--quit` only *posts* the quit request; the running instance
// then disconnects on its own runtime with an 8 s bounded teardown before
// the process (and its single-instance mutex) goes away. Polling the mutex
// is the direct signal: OpenMutex fails once the old process is gone.
function OpenMutex(dwDesiredAccess: LongWord; bInheritHandle: Boolean;
  lpName: String): THandle; external 'OpenMutexW@kernel32.dll stdcall';
function CloseHandle(hObject: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
const SYNCHRONIZE_MUTEX = $00100000;

function SingleInstanceHeld: Boolean;
var
  H: THandle;
begin
  H := OpenMutex(SYNCHRONIZE_MUTEX, False, 'Local\Todnet.SingleInstance.9f2c');
  if H <> 0 then
  begin
    CloseHandle(H);
    Result := True;
  end
  else
    Result := False;
end;

// PLT-W-01: ask any running instance to disconnect and quit gracefully
// before uninstall removes the binary so system proxy, NRPT, and suppressed
// routes are restored instead of stranded. Also clear the per-user Run key
// unconditionally (it may have been written by the app rather than this setup).
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ResultCode: Integer;
  WaitedMs: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    if FileExists(ExpandConstant('{app}\{#MyAppExeName}')) then
    begin
      Exec(ExpandConstant('{app}\{#MyAppExeName}'), '--quit', '', SW_HIDE,
           ewWaitUntilTerminated, ResultCode);
      WaitedMs := 0;
      while SingleInstanceHeld and (WaitedMs < 12000) do
      begin
        Sleep(250);
        WaitedMs := WaitedMs + 250;
      end;
    end;
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Todnet');
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  WaitedMs: Integer;
begin
  // Ask a running copy to quit gracefully (via its authenticated local
  // API) so its files can be replaced; CloseApplications remains the
  // fallback if it does not answer.
  if FileExists(ExpandConstant('{app}\{#MyAppExeName}')) then
  begin
    Exec(ExpandConstant('{app}\{#MyAppExeName}'), '--quit', '', SW_HIDE,
         ewWaitUntilTerminated, ResultCode);
    // Bounded poll: the app's quit teardown is capped at 8 s; allow margin
    // for process exit, then refuse to replace files under a live process
    // (Inno's CloseApplications prompt is the last-resort fallback).
    WaitedMs := 0;
    while SingleInstanceHeld and (WaitedMs < 12000) do
    begin
      Sleep(250);
      WaitedMs := WaitedMs + 250;
    end;
    if SingleInstanceHeld then
    begin
      Result := 'Todnet is still running and did not quit in time. ' +
                'Quit Todnet from the system tray, then run this installer again.';
      Exit;
    end;
  end;
  Result := '';
end;

// PLT-W-16: dotted-numeric version compare for the downgrade warning
// (returns >0 when A is newer than B, <0 when older, 0 when equal).
function CompareDottedVersion(A, B: String): Integer;
var
  PA, PB, NA, NB: Integer;
  CA, CB: Char;
begin
  Result := 0;
  PA := 1;
  PB := 1;
  while (PA <= Length(A)) or (PB <= Length(B)) do
  begin
    NA := 0;
    while (PA <= Length(A)) and (A[PA] >= '0') and (A[PA] <= '9') do
    begin
      NA := NA * 10 + (Ord(A[PA]) - Ord('0'));
      PA := PA + 1;
    end;
    NB := 0;
    while (PB <= Length(B)) and (B[PB] >= '0') and (B[PB] <= '9') do
    begin
      NB := NB * 10 + (Ord(B[PB]) - Ord('0'));
      PB := PB + 1;
    end;
    if NA > NB then
    begin
      Result := 1;
      Exit;
    end;
    if NA < NB then
    begin
      Result := -1;
      Exit;
    end;
    if (PA <= Length(A)) and (A[PA] = '.') then
      PA := PA + 1;
    if (PB <= Length(B)) and (B[PB] = '.') then
      PB := PB + 1;
    CA := #0;
    CB := #0;
    if PA <= Length(A) then CA := A[PA];
    if PB <= Length(B) then CB := B[PB];
    if (CA = #0) and (CB = #0) then
      Break;
  end;
end;

function InitializeSetup: Boolean;
var
  InstalledVersion: String;
  ErrorCode: Integer;
begin
  Result := True;
  // PLT-W-16: warn before a silent downgrade overwrites a newer exe
  // (same AppId + ignoreversion otherwise replaces it without a word).
  if RegQueryStringValue(HKLM,
      'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{#SetupSetting("AppId")}_is1',
      'DisplayVersion', InstalledVersion) then
  begin
    if CompareDottedVersion('{#MyAppVersion}', InstalledVersion) < 0 then
    begin
      if MsgBox('A newer version of Todnet (' + InstalledVersion +
                ') is already installed. This installer is version {#MyAppVersion}.' + #13#10 + #13#10 +
                'Continue and replace the newer version with this older one?',
                mbConfirmation, MB_YESNO) = IDNO then
      begin
        Result := False;
        Exit;
      end;
    end;
  end;
  if not WebView2Installed then
  begin
    // Offer to open the download page instead of asking the user to type
    // a bare URL (offline/LTSC machines otherwise dead-end here).
    if MsgBox('Todnet needs the Microsoft WebView2 Runtime, which is not installed on this computer.' + #13#10 + #13#10 +
              'Open the Microsoft WebView2 download page now?' + #13#10 +
              '(Install it, then run this installer again. If this computer is offline, copy the installer to a machine with network access.)',
              mbError, MB_YESNO) = IDYES then
      ShellExec('open', 'https://developer.microsoft.com/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, ErrorCode);
    Result := False;
  end;
end;

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Launch {#MyAppName}"; Flags: nowait postinstall skipifsilent
