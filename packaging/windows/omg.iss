; oh-my-gravastar (omg) — per-user Windows installer.
;
; CLI-appropriate model (unlike a GUI app installer): no admin rights,
; installs under %LOCALAPPDATA%\Programs by default, optional PATH
; entry, no shortcuts required, no service/daemon. User state
; (plans/snapshots/backups under the omg state directories) is never
; touched by install, upgrade or uninstall.
;
; Build via packaging/windows/build-installer.ps1, which stages the
; files and passes /DAppVersion, /DSourceDir and /DOutputDir.
; UNVERIFIED in the authoring environment (no Windows/Inno Setup);
; the release workflow builds and smoke-tests it on windows-latest.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\installer-stage"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\target\installer"
#endif

[Setup]
AppId={{60675984-D85C-5F6C-AB70-C2F8E2947066}
AppName=oh-my-gravastar (omg)
AppVersion={#AppVersion}
AppPublisher=oh-my-gravastar contributors
AppPublisherURL=https://github.com/quangdang46/oh-my-gravastar
DefaultDirName={localappdata}\Programs\oh-my-gravastar
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=omg-{#AppVersion}-Setup-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
UninstallDisplayName=oh-my-gravastar (omg) {#AppVersion}
LicenseFile={#SourceDir}\LICENSE

[Tasks]
Name: "addtopath"; Description: "Add omg to my PATH (recommended)"; GroupDescription: "Command line:"

[Files]
Source: "{#SourceDir}\omg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\docs\platforms.md"; DestDir: "{app}\docs"; Flags: ignoreversion
Source: "{#SourceDir}\examples\*"; DestDir: "{app}\examples"; Flags: ignoreversion recursesubdirs
Source: "{#SourceDir}\completions\*"; DestDir: "{app}\completions"; Flags: ignoreversion recursesubdirs

[Code]
const
  EnvironmentKey = 'Environment';

function PathContains(const PathValue, Dir: string): Boolean;
begin
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(PathValue) + ';') > 0;
end;

procedure AddAppToPath;
var
  PathValue: string;
begin
  if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', PathValue) then
    PathValue := '';
  if not PathContains(PathValue, ExpandConstant('{app}')) then
  begin
    if (PathValue <> '') and (Copy(PathValue, Length(PathValue), 1) <> ';') then
      PathValue := PathValue + ';';
    PathValue := PathValue + ExpandConstant('{app}');
    RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', PathValue);
  end;
end;

procedure RemoveAppFromPath;
var
  PathValue, Dir, NewValue, Entry: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', PathValue) then
    Exit;
  Dir := ExpandConstant('{app}');
  NewValue := '';
  while PathValue <> '' do
  begin
    P := Pos(';', PathValue);
    if P = 0 then
    begin
      Entry := PathValue;
      PathValue := '';
    end
    else
    begin
      Entry := Copy(PathValue, 1, P - 1);
      PathValue := Copy(PathValue, P + 1, MaxInt);
    end;
    if (Entry <> '') and (Uppercase(Entry) <> Uppercase(Dir)) then
    begin
      if NewValue <> '' then
        NewValue := NewValue + ';';
      NewValue := NewValue + Entry;
    end;
  end;
  RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', NewValue);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddAppToPath;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  { Remove only our own PATH entry; user state directories are
    deliberately left alone. }
  if CurUninstallStep = usPostUninstall then
    RemoveAppFromPath;
end;
