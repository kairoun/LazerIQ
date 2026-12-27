#ifndef AppVersion
  #define AppVersion "dev"
#endif
#ifndef StageDir
  #define StageDir "..\build\windows\LAZERIQ"
#endif
#ifndef OutDir
  #define OutDir "..\dist"
#endif

[Setup]
AppId={{8F9E1C2D-5B6A-4E81-9B10-4D3C7A9E2B11}
AppName=LAZERIQ
AppVersion={#AppVersion}
AppVerName=LAZERIQ {#AppVersion}
AppPublisher=LAZERIQ
AppPublisherURL=https://github.com/kairoun/LazerIQ
AppSupportURL=https://github.com/kairoun/LazerIQ/issues
DefaultDirName={localappdata}\Programs\LAZERIQ
DefaultGroupName=LAZERIQ
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=lazeriq.ico
UninstallDisplayIcon={app}\LAZERIQ.exe
OutputDir={#OutDir}
OutputBaseFilename=LAZERIQ-{#AppVersion}-win64-setup
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "autostart"; Description: "Запускать LAZERIQ автоматически при входе в Windows"; GroupDescription: "Дополнительно:"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\LAZERIQ"; Filename: "{app}\LAZERIQ.exe"
Name: "{autodesktop}\LAZERIQ"; Filename: "{app}\LAZERIQ.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "LAZERIQ"; ValueData: """{app}\LAZERIQ.exe"" --headless"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\LAZERIQ.exe"; Description: "Запустить LAZERIQ"; Flags: nowait postinstall skipifsilent

[Code]
function IsWebView2Installed: Boolean;
var
  Ver: String;
begin
  Result :=
    (RegQueryStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0')) or
    (RegQueryStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0')) or
    (RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0'));
end;

function InitializeSetup: Boolean;
var
  ErrCode: Integer;
begin
  Result := True;
  if (not WizardSilent) and (not IsWebView2Installed) then
  begin
    if MsgBox(
      'Для нативного окна LAZERIQ требуется Microsoft Edge WebView2 Runtime (обычно уже встроен в Windows 10/11).' + #13#10 +
      'Открыть официальную страницу загрузки WebView2 прямо сейчас?',
      mbConfirmation, MB_YESNO) = IDYES then
    begin
      ShellExec('open', 'https://developer.microsoft.com/en-us/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, ErrCode);
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if CurStep = ssInstall then
  begin
    // Gracefully stop any running LAZERIQ instance from previous install before overwriting files
    Exec('powershell.exe',
      '-NoProfile -WindowStyle Hidden -Command "try { Invoke-RestMethod -Method Post -Uri http://127.0.0.1:8765/api/system/shutdown -TimeoutSec 2 } catch {} ; Start-Sleep -Milliseconds 600"',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  end;
end;
