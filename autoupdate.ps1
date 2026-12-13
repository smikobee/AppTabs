# AppTabs auto-update: keeps this folder in step with GitHub's dev branch
# (github.com/smikobee/AppTabs: changes are tested here first, then merged
# into main, which is what people download), and whenever the code changes (from GitHub
# or edited here), rebuilds and restarts AppTabs. Leave it running; close
# this window to stop it.
$ErrorActionPreference = 'Continue'
Set-Location -LiteralPath $PSScriptRoot
$Host.UI.RawUI.WindowTitle = 'AppTabs auto-update'

# Find cargo (PATH first, then the default rustup location).
$cargo = (Get-Command cargo -ErrorAction SilentlyContinue).Source
if (-not $cargo) { $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe' }

$watch = @('src', 'Cargo.toml', 'build.rs', 'apptabs.rc', 'assets', 'fonts')
$exe = Join-Path $PSScriptRoot 'target\release\apptabs.exe'

$repo = 'smikobee/AppTabs'
$branch = 'dev'
# What's brought over from GitHub (the build output and your own files stay).
$synced = @('src', 'Cargo.toml', 'Cargo.lock', 'build.rs', 'apptabs.rc', 'assets', 'fonts', 'autoupdate.ps1', 'autoupdate.bat', 'update.bat', 'README.md', 'LICENSE', '.gitignore')
$shaFile = Join-Path $PSScriptRoot '.synced-commit'
$script:etag = $null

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

# Is there a newer commit on GitHub? Asks with the last answer's tag, so
# "nothing new" is quick and doesn't count against GitHub's limits.
function Get-NewCommit {
    $headers = @{ 'User-Agent' = 'AppTabs-autoupdate'; 'Accept' = 'application/vnd.github.sha' }
    if ($script:etag) { $headers['If-None-Match'] = $script:etag }
    try {
        $r = Invoke-WebRequest -UseBasicParsing -Uri "https://api.github.com/repos/$repo/commits/$branch" -Headers $headers -TimeoutSec 15
    } catch {
        return $null  # 304 (nothing new), offline, or GitHub busy: try again later
    }
    $script:etag = $r.Headers['ETag']
    $c = $r.Content
    if ($c -is [byte[]]) { $c = [Text.Encoding]::UTF8.GetString($c) }
    $sha = ([string]$c).Trim()
    if ($sha -notmatch '^[0-9a-f]{40}$') { return $null }
    $have = if (Test-Path -LiteralPath $shaFile) { (Get-Content -LiteralPath $shaFile -Raw).Trim() } else { '' }
    if ($sha -and $sha -ne $have) { return $sha }
    return $null
}

# Bring this folder up to GitHub's version of that commit. The file watcher
# below then sees the change and rebuilds.
function Sync-FromGitHub($sha) {
    Say "New version on GitHub ($($sha.Substring(0,7))). Downloading..." 'Cyan'
    $tmp = Join-Path $env:TEMP "apptabs-sync-$sha"
    $zip = "$tmp.zip"
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "https://codeload.github.com/$repo/zip/$sha" -OutFile $zip -TimeoutSec 120
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force }
        Expand-Archive -LiteralPath $zip -DestinationPath $tmp -Force
        $root = Get-ChildItem -LiteralPath $tmp -Directory | Select-Object -First 1
        $selfBefore = (Get-FileHash -LiteralPath $PSCommandPath).Hash
        foreach ($item in $synced) {
            $from = Join-Path $root.FullName $item
            if (-not (Test-Path -LiteralPath $from)) { continue }
            $to = Join-Path $PSScriptRoot $item
            if ((Get-Item -LiteralPath $from).PSIsContainer) {
                # Folders are replaced whole, so files deleted on GitHub go too.
                if (Test-Path -LiteralPath $to) { Remove-Item -LiteralPath $to -Recurse -Force }
                Copy-Item -LiteralPath $from -Destination $to -Recurse -Force
            } else {
                Copy-Item -LiteralPath $from -Destination $to -Force
            }
        }
        Set-Content -LiteralPath $shaFile -Value $sha -NoNewline
        Say 'Up to date with GitHub.' 'Green'
        # This script itself changed: start the new one and bow out.
        if ((Get-FileHash -LiteralPath $PSCommandPath).Hash -ne $selfBefore) {
            Say 'Auto-update itself was updated: restarting it.' 'Yellow'
            Start-Process powershell -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`""
            exit
        }
    } catch {
        Say "Couldn't download from GitHub ($($_.Exception.Message)). Will try again." 'Red'
    } finally {
        Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Say "Watching GitHub ($repo) and $PSScriptRoot for changes. Leave this window open; close it to stop." 'Yellow'
$sha = Get-NewCommit
if ($sha) { Sync-FromGitHub $sha }
if (-not (Get-Process -Name apptabs -ErrorAction SilentlyContinue)) {
    Say 'AppTabs is not running: building and starting it now.' 'Yellow'
    Update-AppTabs
}
$last = Fingerprint

$tick = 0
while ($true) {
    Start-Sleep -Seconds 2
    # Every 30 seconds: anything new on GitHub?
    $tick++
    if ($tick % 15 -eq 0) {
        $sha = Get-NewCommit
        if ($sha) { Sync-FromGitHub $sha }
    }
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
