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
procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if CurStep = ssInstall then
  begin
    // Gracefully stop any running LAZERIQ/pythonw instance from previous install before overwriting files
    Exec('powershell.exe',
      '-NoProfile -WindowStyle Hidden -Command "try { Invoke-RestMethod -Method Post -Uri http://127.0.0.1:8765/api/system/shutdown -TimeoutSec 2 } catch {} ; Start-Sleep -Milliseconds 600"',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  end;
end;
