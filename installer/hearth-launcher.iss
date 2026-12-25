#ifndef MyAppVersion
  #define MyAppVersion "0.1.7"
#endif
#ifndef MyAppSourceExe
  #define MyAppSourceExe "..\target\release\hearth-launcher.exe"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\dist"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "Hearth-Launcher-Setup-v" + MyAppVersion + "-windows-x64"
#endif

[Setup]
AppId={{7A9B4C2E-6E8A-4D2B-9A47-8E2F4C1B5D90}
AppName=Hearth Launcher
AppVersion={#MyAppVersion}
AppVerName=Hearth Launcher {#MyAppVersion}
AppPublisher=Hearth Launcher
AppPublisherURL=https://github.com/HasanMansoor89/Hearth-Launcher
AppSupportURL=https://github.com/HasanMansoor89/Hearth-Launcher/issues
DefaultDirName={userappdata}\Hearth Launcher
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#MyOutputDir}
OutputBaseFilename={#MyOutputBaseFilename}
SetupIconFile=..\assets\hearth_a.ico
UninstallDisplayIcon={app}\hearth-launcher.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
MinVersion=10.0.22000
CloseApplications=force

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#MyAppSourceExe}"; DestDir: "{app}"; DestName: "hearth-launcher.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Hearth Launcher"; Filename: "{app}\hearth-launcher.exe"
Name: "{autodesktop}\Hearth Launcher"; Filename: "{app}\hearth-launcher.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\hearth-launcher.exe"; Parameters: "--setup"; Description: "{cm:LaunchProgram,Hearth Launcher (run first-time setup)}"; Flags: nowait postinstall skipifsilent
