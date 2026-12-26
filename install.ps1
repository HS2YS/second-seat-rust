param([switch]$Remove, [string]$Owner = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value)
$ErrorActionPreference = 'Stop'
$bin = "$env:ProgramFiles\Seat"; $data = "$env:ProgramData\Seat"; $report = "$PSScriptRoot\install.log"
$dumps = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\svchost.exe'
$run = "Registry::HKEY_USERS\$Owner\Software\Microsoft\Windows\CurrentVersion\Run"

if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')) {
    $p = Start-Process powershell.exe "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Owner $Owner$(if ($Remove) { ' -Remove' })" -Verb RunAs -Wait -PassThru
    Get-Content $report; exit $p.ExitCode
}

function Write-Report([string]$Text) { "$(Get-Date -Format 'HH:mm:ss.fff') $Text" | Add-Content $report -Encoding UTF8 }
Set-Content $report '' -Encoding UTF8
try {
    if (Test-Path "$data\changed.json") { throw 'The seat is open. Close it and run the installer again.' }
    if (Get-Service Seat -ErrorAction SilentlyContinue) { Stop-Service Seat }
    $old = @(Get-Process Seat, seatview -ErrorAction SilentlyContinue | Where-Object Path -like "$bin\*"); $old | Stop-Process -Force; $old | Wait-Process -Timeout 10
    if ($Remove) {
        sc.exe delete Seat | Out-Null; if ((Get-ItemProperty $dumps -ErrorAction SilentlyContinue).DumpFolder -eq "$data\crash") { Remove-Item $dumps }; Remove-ItemProperty $run Seat -ErrorAction SilentlyContinue; Remove-Item $bin, $data -Recurse -Force; Write-Report 'removed'; exit 0
    }

    New-Item -ItemType Directory -Force $bin, "$data\log" | Out-Null; Remove-Item "$bin\*" -Force; Copy-Item "$PSScriptRoot\dist\*" $bin -Force
    icacls $data /inheritance:r /grant '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-32-545:(OI)(CI)RX' | Out-Null
    icacls "$data\log" /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null
    if (Test-Path "$PSScriptRoot\seat.json") {
        $seat = Get-Content "$PSScriptRoot\seat.json" -Raw -Encoding UTF8 | ConvertFrom-Json
        Add-Type -AssemblyName System.Security
        New-Item "$data\secret" -ItemType File -Force | Out-Null; icacls "$data\secret" /inheritance:r /grant '*S-1-5-18:F' '*S-1-5-32-544:F' | Out-Null
        [IO.File]::WriteAllBytes("$data\secret", [Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($seat.password), $null, 'LocalMachine'))
        $seat.PSObject.Properties.Remove('password'); [IO.File]::WriteAllText("$data\seat.json", ($seat | ConvertTo-Json))
        icacls "$data\seat.json" /grant "*${Owner}:M" | Out-Null; Remove-Item "$PSScriptRoot\seat.json"
    }

    New-Item -ItemType Directory -Force "$data\crash" | Out-Null; icacls "$data\crash" /grant '*S-1-5-20:(OI)(CI)M' | Out-Null
    if (-not (Test-Path $dumps)) { New-Item $dumps -Force | Out-Null; Set-ItemProperty $dumps DumpFolder "$data\crash"; Set-ItemProperty $dumps DumpType 2 -Type DWord; Set-ItemProperty $dumps DumpCount 2 -Type DWord }

    if (-not (Get-Service Seat -ErrorAction SilentlyContinue)) { New-Service Seat "`"$bin\Seat.exe`" service $Owner" -DisplayName 'Second seat' -StartupType Automatic | Out-Null }
    sc.exe failure Seat reset= 86400 actions= restart/2000/restart/5000/restart/30000 | Out-Null
    Set-ItemProperty $run Seat "`"$bin\Seat.exe`""
    Start-Service Seat; explorer.exe "$bin\Seat.exe"
    Write-Report "installed, service $((Get-Service Seat).Status)"
}
catch { Write-Report "FAILED $_ at line $($_.InvocationInfo.ScriptLineNumber)"; exit 1 }
