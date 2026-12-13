# AppTabs auto-update: watches the source, and when it changes, rebuilds
# and restarts AppTabs. Leave it running; close this window to stop it.
$ErrorActionPreference = 'Continue'
Set-Location -LiteralPath $PSScriptRoot
$Host.UI.RawUI.WindowTitle = 'AppTabs auto-update'

# Find cargo (PATH first, then the default rustup location).
$cargo = (Get-Command cargo -ErrorAction SilentlyContinue).Source
if (-not $cargo) { $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }

$watch = @('src', 'Cargo.toml', 'build.rs', 'apptabs.rc', 'assets', 'fonts')
$exe = Join-Path $PSScriptRoot 'target\release\apptabs.exe'

function Say($msg, $color = 'Gray') {
    Write-Host ("[{0:HH:mm:ss}] {1}" -f (Get-Date), $msg) -ForegroundColor $color
}

# A fingerprint of every watched file: name, size and last change.
function Fingerprint {
    $items = Get-ChildItem -LiteralPath $watch -Recurse -File -ErrorAction SilentlyContinue |
        Sort-Object FullName |
        ForEach-Object { '{0}|{1}|{2}' -f $_.FullName, $_.Length, $_.LastWriteTimeUtc.Ticks }
    ($items -join "`n").GetHashCode()
}

function Stop-AppTabs {
    # Ask nicely first so AppTabs puts every docked app back on screen.
    foreach ($n in 'apptabs', 'appdock') {
        Get-Process -Name $n -ErrorAction SilentlyContinue | ForEach-Object { [void]$_.CloseMainWindow() }
        & taskkill /im "$n.exe" 2>&1 | Out-Null
    }
    $deadline = (Get-Date).AddSeconds(4)
    while ((Get-Process -Name apptabs, appdock -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 200
    }
    Get-Process -Name apptabs, appdock -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep -Milliseconds 800  # let Windows release the .exe
    # If something still holds the .exe (AppTabs slow to exit, a virus scan),
    # move it aside: Windows allows renaming a file that's in use, and the
    # build then writes a fresh one.
    if (Test-Path -LiteralPath $exe) {
        $old = Join-Path (Split-Path $exe) 'apptabs-old.exe'
        Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
        try { Move-Item -LiteralPath $exe -Destination $old -Force -ErrorAction Stop } catch {}
    }
}

function Start-AppTabs {
    if (Test-Path -LiteralPath $exe) {
        Start-Process -FilePath $exe -WorkingDirectory $PSScriptRoot
    }
}

function Update-AppTabs {
    Say 'Changes found. Stopping AppTabs (your docked apps go back on screen)...' 'Cyan'
    Stop-AppTabs
    Say 'Building...' 'Cyan'
    & $cargo build --release
    if ($LASTEXITCODE -ne 0) {
        Say 'Build failed (see above). Starting the previous version again.' 'Red'
        $old = Join-Path (Split-Path $exe) 'apptabs-old.exe'
        if (-not (Test-Path -LiteralPath $exe) -and (Test-Path -LiteralPath $old)) {
            Move-Item -LiteralPath $old -Destination $exe -Force -ErrorAction SilentlyContinue
        }
        [console]::beep(400, 300)
    } else {
        Say 'Built. Starting AppTabs.' 'Green'
    }
    Start-AppTabs
}

Say "Watching $PSScriptRoot for changes. Leave this window open; close it to stop." 'Yellow'
if (-not (Get-Process -Name apptabs -ErrorAction SilentlyContinue)) {
    Say 'AppTabs is not running: building and starting it now.' 'Yellow'
    Update-AppTabs
}
$last = Fingerprint

while ($true) {
    Start-Sleep -Seconds 2
    $now = Fingerprint
    if ($now -eq $last) { continue }
    # Wait until the files stop changing (several arrive one after another).
    do {
        $prev = $now
        Start-Sleep -Seconds 2
        $now = Fingerprint
    } while ($now -ne $prev)
    Update-AppTabs
    $last = Fingerprint
    Say 'Watching for changes...' 'Yellow'
}
