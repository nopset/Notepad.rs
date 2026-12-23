; Inno Setup. Installs for the user alone, without administrator rights.
; iscc /DVersion=0.1.0 installer\notepad-rs.iss

#ifndef Version
  #error Give the version with /DVersion=
#endif
#ifndef Program
  #define Program "..\target\release\notepad-rs.exe"
#endif

[Setup]
AppId={{6C0B7F0E-3B7D-4E59-9C57-5B0B2B7A4E11}
AppName=notepad.rs
AppVersion={#Version}
AppVerName=notepad.rs {#Version}
AppPublisher=nopset
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\notepad.rs
DisableDirPage=auto
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\notepad-rs.exe
UninstallDisplayName=notepad.rs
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
en.OpenWith=Show notepad.rs in "Open with" for text files
pt.OpenWith=Mostrar o notepad.rs em "Abrir com" nos arquivos de texto
en.RemoveNotes=Also delete the unsaved notes and the settings of notepad.rs?%n%nFiles that you saved are not touched.
pt.RemoveNotes=Apagar também as notas não salvas e as configurações do notepad.rs?%n%nOs arquivos que você salvou não são alterados.

en.IsOpen=notepad.rs is open. Close it to go on.
pt.IsOpen=O notepad.rs está aberto. Feche-o para continuar.

[Tasks]
Name: "openwith"; Description: "{cm:OpenWith}"
Name: "desktop"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Program}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\target\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\notepad.rs"; Filename: "{app}\notepad-rs.exe"
Name: "{autodesktop}\notepad.rs"; Filename: "{app}\notepad-rs.exe"; Tasks: desktop

[Run]
Filename: "{app}\notepad-rs.exe"; Parameters: "--register"; Tasks: openwith; Flags: runhidden
Filename: "{app}\notepad-rs.exe"; Description: "{cm:LaunchProgram,notepad.rs}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\notepad-rs.exe"; Parameters: "--unregister"; Flags: runhidden; RunOnceId: "unregister"

[Code]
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
