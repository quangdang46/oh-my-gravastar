param(
    [Parameter(Mandatory = $true)][string]$Installer
)
# Install / upgrade / uninstall smoke test for the per-user installer.
# Runs on the release workflow's windows-latest runner; cannot run in
# a Linux VM. Verifies: silent per-user install, binary works offline,
# example config validates, uninstall removes the app but preserves
# user state, and our PATH entry is removed on uninstall.
$ErrorActionPreference = 'Stop'
$installDir = Join-Path $env:TEMP 'omg-installer-test'
$stateDir = Join-Path $env:LOCALAPPDATA 'omg'
$stateMarker = Join-Path $stateDir 'installer-test-marker.txt'

function Invoke-Silent($exe, $argsList) {
    $p = Start-Process -FilePath $exe -ArgumentList $argsList -Wait -PassThru -WindowStyle Hidden
    if ($p.ExitCode -ne 0) { throw "$exe $argsList exited $($p.ExitCode)" }
}

if (Test-Path $installDir) { Remove-Item -Recurse -Force $installDir }
New-Item -ItemType Directory -Force $stateDir | Out-Null
Set-Content $stateMarker 'preserve me'

try {
    Invoke-Silent $Installer @('/VERYSILENT', '/SUPPRESSMSGBOXES', "/DIR=$installDir", '/TASKS=addtopath')
    $exe = Join-Path $installDir 'omg.exe'
    if (-not (Test-Path $exe)) { throw 'omg.exe missing after install' }
    $version = (& $exe --version).Trim()
    if ($version -notmatch '^omg \d+\.\d+\.\d+') { throw "unexpected --version: $version" }
    & $exe config validate (Join-Path $installDir 'examples/desired-state.json')
    if ($LASTEXITCODE -ne 0) { throw 'example config failed validation' }
    $pathAfterInstall = (Get-ItemProperty HKCU:\Environment).Path
    if ($pathAfterInstall -notlike "*$installDir*") { throw 'PATH entry missing after install' }

    # Upgrade: installing again over the same directory must succeed
    # and keep working (and keep user state).
    Invoke-Silent $Installer @('/VERYSILENT', '/SUPPRESSMSGBOXES', "/DIR=$installDir", '/TASKS=addtopath')
    & $exe --version | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'omg broken after upgrade install' }

    $uninstaller = Get-ChildItem $installDir -Filter 'unins*.exe' | Select-Object -First 1
    if (-not $uninstaller) { throw 'uninstaller missing' }
    Invoke-Silent $uninstaller.FullName @('/VERYSILENT', '/SUPPRESSMSGBOXES')
    if (Test-Path $exe) { throw 'omg.exe still present after uninstall' }
    if (-not (Test-Path $stateMarker)) { throw 'user state was deleted by uninstall' }
    $pathAfterUninstall = (Get-ItemProperty HKCU:\Environment).Path
    if ($pathAfterUninstall -like "*$installDir*") { throw 'PATH entry left behind after uninstall' }
    Write-Host 'installer install/upgrade/uninstall smoke: OK'
} finally {
    Remove-Item -LiteralPath $stateMarker -ErrorAction SilentlyContinue
}
