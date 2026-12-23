# Installs, updates and uninstalls without questions. Only for a computer without notepad.rs: it
# leaves nothing there. The workflow runs it on a clean one.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = "Stop"

$folder = "$env:LOCALAPPDATA\Programs\notepad.rs"
$notes = "$env:LOCALAPPDATA\notepad.rs"
$types = "HKCU:\Software\Classes\.txt\OpenWithProgids"
if ((Test-Path $folder) -or (Test-Path $notes)) { throw "notepad.rs is already on this computer" }

function Check($what, $is) { if (!$is) { throw "Failed: $what" }; "ok: $what" }
function Run($program) {
    $run = Start-Process $program -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
    Check "$(Split-Path -Leaf $program) ends well" ($run.ExitCode -eq 0)
}

Run $Setup
foreach ($name in "notepad-rs.exe", "LICENSE.txt", "THIRD-PARTY.txt") { Check $name (Test-Path "$folder\$name") }
Check "in the start menu" (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\notepad.rs.lnk")
Check "in Open with" ((Get-Item $types).GetValueNames() -contains "notepad.rs.text")

$text = "$env:TEMP\notepad-rs-test.txt"
"text" | Set-Content $text
$program = Start-Process "$folder\notepad-rs.exe" -ArgumentList $text -PassThru
for ($n = 0; $n -lt 100 -and !$program.MainWindowTitle; $n++) { Start-Sleep -Milliseconds 100; $program.Refresh() }
Check "opens a file" ($program.MainWindowTitle -like "notepad-rs-test.txt*")

# The same installer again, as an update with the program open.
Run $Setup
Check "still installed" (Test-Path "$folder\notepad-rs.exe")
$program.Refresh()
if (!$program.HasExited) { $null = $program.CloseMainWindow(); Check "closes" ($program.WaitForExit(10000)) }
Check "the session was kept" (Test-Path "$notes\session.json")

Run "$folder\unins000.exe"
for ($n = 0; $n -lt 100 -and (Test-Path $folder); $n++) { Start-Sleep -Milliseconds 100 }
Check "the program is gone" (!(Test-Path $folder))
Check "Open with is as before" (!((Get-Item $types -ErrorAction SilentlyContinue)?.GetValueNames() -contains "notepad.rs.text"))
Check "the notes stay" (Test-Path "$notes\session.json")
Remove-Item -Recurse $notes, $text
