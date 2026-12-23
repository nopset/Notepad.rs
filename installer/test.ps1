# Installs, updates and uninstalls without questions. Only for a computer without Notepad.rs: it
# leaves nothing there. The workflow runs it on a clean one.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = "Stop"

$folder = "$env:ProgramFiles\notepad.rs"
$notes = "$env:LOCALAPPDATA\notepad.rs"
$types = "HKCU:\Software\Classes\.txt\OpenWithProgids"
if ((Test-Path $folder) -or (Test-Path $notes)) { throw "Notepad.rs is already on this computer" }

function Check($what, $is) { if (!$is) { throw "Failed: $what" }; "ok: $what" }
function Run($program) {
    $run = Start-Process $program -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
    Check "$(Split-Path -Leaf $program) ends well" ($run.ExitCode -eq 0)
}

Run $Setup
foreach ($name in "notepad-rs.exe", "LICENSE.txt", "THIRD-PARTY.txt") { Check $name (Test-Path "$folder\$name") }
Check "in the start menu" (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\Notepad.rs.lnk")
Check "in Open with" ((Get-Item $types).GetValueNames() -contains "notepad.rs.text")

Check "files keep the picture of Windows" ((Get-Item "HKCU:\Software\Classes\notepad.rs.text\DefaultIcon").GetValue("") -like "*imageres.dll,-102")

$rules = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\notepad.exe"
Check "takes the place of Notepad" ((Get-ItemProperty $rules).Debugger -eq "`"$folder\notepad-rs.exe`" --notepad")

$text = "$env:TEMP\notepad-rs-test.txt"
"text" | Set-Content $text
$program = Start-Process "$folder\notepad-rs.exe" -ArgumentList $text -PassThru
for ($n = 0; $n -lt 100 -and !$program.MainWindowTitle; $n++) { Start-Sleep -Milliseconds 100; $program.Refresh() }
Check "opens a file" ($program.MainWindowTitle -like "notepad-rs-test.txt*")

# By name and by path, as other programs start it. The first one ends when its tab is closed.
$other = "$env:TEMP\notepad-rs other.txt"
"other" | Set-Content $other
foreach ($notepad in "notepad", "$env:SystemRoot\notepad.exe", "$env:SystemRoot\System32\notepad.exe", "$env:SystemRoot\SysWOW64\notepad.exe") {
    if ($notepad -like "*\*" -and !(Test-Path $notepad)) { "not here: $notepad"; continue }
    $start = Start-Process $notepad -ArgumentList $other -PassThru
    for ($n = 0; $n -lt 100 -and $program.MainWindowTitle -notlike "notepad-rs other.txt*"; $n++) { Start-Sleep -Milliseconds 100; $program.Refresh() }
    Check "$notepad opens Notepad.rs" ($program.MainWindowTitle -like "notepad-rs other.txt*")
    Check "$notepad waits" (!$start.WaitForExit(300))
    # Ctrl+W
    Add-Type -Namespace Test -Name Window -MemberDefinition '[DllImport("user32.dll")] public static extern IntPtr SendMessageW(IntPtr w, uint m, IntPtr a, IntPtr b);' -ErrorAction SilentlyContinue
    $null = [Test.Window]::SendMessageW($program.MainWindowHandle, 0x111, 104, 0)
    Check "$notepad ends with the tab" ($start.WaitForExit(10000))
    $program.Refresh()
}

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
Check "Notepad is itself again" (!(Get-ItemProperty $rules -ErrorAction SilentlyContinue)?.Debugger)
$notepad = Start-Process "$env:SystemRoot\System32\notepad.exe" -PassThru
Start-Sleep 2
Check "notepad.exe starts" (Get-Process notepad -ErrorAction SilentlyContinue)
Get-Process notepad | Stop-Process
Check "the notes stay" (Test-Path "$notes\session.json")
Remove-Item -Recurse $notes, $text, $other
