; Inno Setup script for the Windows installer. Built by .github/workflows/release.yml:
;   ISCC /DAppVersion=0.2.0 /DBinDir=<dir with the .exe files> /DOutDir=<dist> unrealizer.iss
; Installs per user by default (no admin prompt); the user can choose all users instead.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef BinDir
  #define BinDir "..\..\target\release"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif

[Setup]
AppId={{6F1B7E2A-3C59-4D8E-9A41-2B7C0E5D9F13}
AppName=Unrealizer
AppVersion={#AppVersion}
AppPublisher=Unrealizer contributors
AppPublisherURL=https://github.com/urpackage-org/Unrealizer
LicenseFile=..\..\LICENSE
DefaultDirName={autopf}\Unrealizer
DefaultGroupName=Unrealizer
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes
OutputDir={#OutDir}
OutputBaseFilename=unrealizer-{#AppVersion}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\unrealizer-viewer.exe

[Tasks]
Name: "addtopath"; Description: "Add the unrealizer command to PATH"; GroupDescription: "Command line:"
Name: "desktopicon"; Description: "Create a desktop shortcut for the viewer"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "{#BinDir}\unrealizer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\unrealizer-viewer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LEGAL.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\BRING-YOUR-OWN-GAME-FILES.txt"; DestDir: "{app}"; Flags: ignoreversion isreadme

[Icons]
Name: "{group}\Unrealizer Viewer"; Filename: "{app}\unrealizer-viewer.exe"
Name: "{group}\Uninstall Unrealizer"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Unrealizer Viewer"; Filename: "{app}\unrealizer-viewer.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\unrealizer-viewer.exe"; Description: "Launch the Unrealizer viewer"; Flags: nowait postinstall skipifsilent unchecked

[Code]
const
  UserEnvKey = 'Environment';
  SystemEnvKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';

function EnvRoot: Integer;
begin
  if IsAdminInstallMode then Result := HKEY_LOCAL_MACHINE else Result := HKEY_CURRENT_USER;
end;

function EnvKey: String;
begin
  if IsAdminInstallMode then Result := SystemEnvKey else Result := UserEnvKey;
end;

function PathHas(const Paths, Dir: String): Boolean;
begin
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') > 0;
end;

procedure AddToPath(const Dir: String);
var
  Paths: String;
begin
  if not RegQueryStringValue(EnvRoot, EnvKey, 'Path', Paths) then Paths := '';
  if PathHas(Paths, Dir) then Exit;
  if (Paths <> '') and (Copy(Paths, Length(Paths), 1) <> ';') then Paths := Paths + ';';
  RegWriteExpandStringValue(EnvRoot, EnvKey, 'Path', Paths + Dir);
end;

procedure RemoveFromPath(const Dir: String);
var
  Paths: String;
  P: Integer;
begin
  if not RegQueryStringValue(EnvRoot, EnvKey, 'Path', Paths) then Exit;
  Paths := ';' + Paths + ';';
  P := Pos(';' + Uppercase(Dir) + ';', Uppercase(Paths));
  if P = 0 then Exit;
  Delete(Paths, P, Length(Dir) + 1);
  Paths := Copy(Paths, 2, Length(Paths) - 2);
  RegWriteExpandStringValue(EnvRoot, EnvKey, 'Path', Paths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromPath(ExpandConstant('{app}'));
end;
