; Inno Setup. The program takes the place of the Windows Notepad, which is a setting for the whole
; computer: it needs an administrator, and a folder where no other program can change the file.
; With /CURRENTUSER it installs for one user, without rights and without taking that place.
; iscc /DVersion=0.1.0 installer\notepad-rs.iss

#ifndef Version
  #error Give the version with /DVersion=
#endif
#ifndef Program
  #define Program "..\target\release\notepad-rs.exe"
#endif

[Setup]
AppId={{6C0B7F0E-3B7D-4E59-9C57-5B0B2B7A4E11}
AppName=Notepad.rs
AppVersion={#Version}
AppVerName=Notepad.rs {#Version}
AppPublisher=nopset
VersionInfoVersion={#Version}
DefaultDirName={autopf}\notepad.rs
DisableDirPage=auto
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=commandline
UsedUserAreasWarning=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\notepad-rs.exe
UninstallDisplayName=Notepad.rs
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
OutputDir=..\target\installer
OutputBaseFilename=notepad-rs-{#Version}-setup

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "pt"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[CustomMessages]
en.Replace=Replace the Windows Notepad (whatever starts "notepad" opens Notepad.rs)
pt.Replace=Substituir o Bloco de Notas do Windows (tudo o que inicia "notepad" abre o Notepad.rs)
en.Remove=Remove the Microsoft Notepad, after opening its notes here
pt.Remove=Remover o Bloco de Notas da Microsoft, depois de abrir as notas dele aqui
en.Default=Choose Notepad.rs as the default app for text files, in the Windows settings
pt.Default=Escolher o Notepad.rs como aplicativo padrão para arquivos de texto, nas Configurações do Windows
en.RemoveNotes=Also delete the unsaved notes and the settings of Notepad.rs?%n%nFiles that you saved are not touched.
pt.RemoveNotes=Apagar também as notas não salvas e as configurações do Notepad.rs?%n%nOs arquivos que você salvou não são alterados.

en.IsOpen=Notepad.rs is open. Close it to go on.
pt.IsOpen=O Notepad.rs está aberto. Feche-o para continuar.

[Tasks]
Name: "replace"; Description: "{cm:Replace}"; Check: IsAdminInstallMode
Name: "remove"; Description: "{cm:Remove}"; Flags: unchecked; Check: HasNotepad
Name: "desktop"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Program}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\target\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Notepad.rs"; Filename: "{app}\notepad-rs.exe"
Name: "{autodesktop}\Notepad.rs"; Filename: "{app}\notepad-rs.exe"; Tasks: desktop

[Run]
Filename: "{app}\notepad-rs.exe"; Parameters: "--register"; Flags: runasoriginaluser
Filename: "{app}\notepad-rs.exe"; Parameters: "--replace"; Tasks: replace
Filename: "{app}\notepad-rs.exe"; Parameters: "--restore"; Tasks: not replace; Check: IsAdminInstallMode
Filename: "{app}\notepad-rs.exe"; Description: "{cm:LaunchProgram,Notepad.rs}"; Flags: nowait postinstall skipifsilent runasoriginaluser; Tasks: not remove
Filename: "{app}\notepad-rs.exe"; Parameters: "--remove-notepad"; Description: "{cm:LaunchProgram,Notepad.rs}"; Flags: nowait postinstall skipifsilent runasoriginaluser; Tasks: remove
Filename: "{app}\notepad-rs.exe"; Parameters: "--default"; Description: "{cm:Default}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{app}\notepad-rs.exe"; Parameters: "--restore"; RunOnceId: "restore"; Check: IsAdminInstallMode
Filename: "{app}\notepad-rs.exe"; Parameters: "--unregister"; RunOnceId: "unregister"

[Code]
function HasNotepad: Boolean;
begin
  Result := DirExists(ExpandConstant('{localappdata}\Packages\Microsoft.WindowsNotepad_8wekyb3d8bbwe'));
end;

// Windows does not let anyone write to a program that runs.
function IsOpen: Boolean;
var
  Program_: TFileStream;
begin
  Result := False;
  if FileExists(ExpandConstant('{app}\notepad-rs.exe')) then
    try
      Program_ := TFileStream.Create(ExpandConstant('{app}\notepad-rs.exe'), fmOpenReadWrite);
      Program_.Free;
    except
      Result := True;
    end;
end;

function InitializeUninstall: Boolean;
begin
  Result := True;
  while Result and IsOpen do
    Result := not UninstallSilent and
      (MsgBox(CustomMessage('IsOpen'), mbInformation, MB_OKCANCEL) = IDOK);
end;

// Notes are only deleted when the user says so, and never without a question.
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Notes: String;
begin
  Notes := ExpandConstant('{localappdata}\notepad.rs');
  if (Step = usPostUninstall) and DirExists(Notes) and not UninstallSilent then
    if MsgBox(CustomMessage('RemoveNotes'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(Notes, True, True, True);
end;
