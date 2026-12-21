; iscc /DAppVersion=1.2.3 /DBinDir=<absolute dir with the exes> /DOutDir=<absolute output dir> berber.iss
#define Root "..\.."

[Setup]
AppId={{6F1B7C5E-2B0A-4C2E-9E58-6C1E2B9A4D31}
AppName=Berber
AppVersion={#AppVersion}
AppPublisher=pasaj
AppPublisherURL=https://github.com/pasaj-sh/berber
DefaultDirName={autopf}\Berber
DefaultGroupName=Berber
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile={#Root}\assets\icons\berber.ico
UninstallDisplayIcon={app}\berber-app.exe
LicenseFile={#Root}\LICENSE-MIT
OutputDir={#OutDir}
OutputBaseFilename=berber-{#AppVersion}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinDir}\berber-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\berber.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE-MIT"; DestDir: "{app}"
Source: "{#Root}\LICENSE-APACHE"; DestDir: "{app}"
Source: "{#Root}\crates\berber-core\assets\fonts\OFL-*.txt"; DestDir: "{app}\licenses"

[Icons]
Name: "{autoprograms}\Berber"; Filename: "{app}\berber-app.exe"
Name: "{autodesktop}\Berber"; Filename: "{app}\berber-app.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\berber-app.exe"; Description: "{cm:LaunchProgram,Berber}"; Flags: nowait postinstall skipifsilent
