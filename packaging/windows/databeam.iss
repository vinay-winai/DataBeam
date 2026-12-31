#ifndef MyAppVersion
  #define MyAppVersion "1.6.1"
#endif

[Setup]
AppId={{5B9F2E7A-3C4D-4E8B-9F1A-2D6C8B0E4F12}
AppName=DataBeam
AppVersion={#MyAppVersion}
AppPublisher=DataBeam
AppPublisherURL=https://wisesloth.pages.dev/DataBeam/
AppSupportURL=https://github.com/vinay-winai/DataBeam/issues
AppUpdatesURL=https://github.com/vinay-winai/DataBeam/releases
DefaultDirName={localappdata}\Programs\DataBeam
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=DataBeam_windows-x64-setup
SetupIconFile=..\..\assets\icons\icon.ico
UninstallDisplayIcon={app}\databeam.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional options:"; Flags: unchecked
Name: "contextmenu"; Description: "Add ""Send with DataBeam"" to the right-click menu for files and folders"; GroupDescription: "Additional options:"

[Files]
Source: "..\..\dist\databeam_windows-x64.exe"; DestDir: "{app}"; DestName: "databeam.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\DataBeam"; Filename: "{app}\databeam.exe"
Name: "{autodesktop}\DataBeam"; Filename: "{app}\databeam.exe"; Tasks: desktopicon

[Registry]
; Explorer invokes one process per selected item; DataBeam coalesces --send calls into one Send list.
; MultiSelectModel=Player raises Windows' legacy multi-select limit from 15 to 100 items.
Root: HKCU; Subkey: "Software\Classes\*\shell\DataBeam"; ValueType: string; ValueName: ""; ValueData: "Send with DataBeam"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\*\shell\DataBeam"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\databeam.exe"",0"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\*\shell\DataBeam"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\*\shell\DataBeam\command"; ValueType: string; ValueName: ""; ValueData: """{app}\databeam.exe"" --send ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\DataBeam"; ValueType: string; ValueName: ""; ValueData: "Send with DataBeam"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\DataBeam"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\databeam.exe"",0"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\DataBeam"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\DataBeam\command"; ValueType: string; ValueName: ""; ValueData: """{app}\databeam.exe"" --send ""%1"""; Tasks: contextmenu

[Run]
Filename: "{app}\databeam.exe"; Description: "Launch DataBeam"; Flags: nowait postinstall skipifsilent
