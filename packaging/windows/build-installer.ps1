param(
    [string]$Compiler,
    [string]$BinaryDir,
    [string]$OutputDir,
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
if (-not $BinaryDir) { $BinaryDir = Join-Path $repo 'target/release' }
if (-not $OutputDir) { $OutputDir = Join-Path $repo 'target/installer' }
if (-not $SkipBuild) {
    Push-Location $repo
    try {
        cargo build --release --locked -p omg
        if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
    } finally { Pop-Location }
}
if (-not $Compiler) {
    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6/ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 7/ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs/Inno Setup 6/ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs/Inno Setup 7/ISCC.exe')
    )
    $Compiler = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $Compiler) { $Compiler = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source }
}
if (-not $Compiler) { throw 'Install Inno Setup 6 or 7, or pass -Compiler with the path to ISCC.exe.' }

$manifest = Get-Content (Join-Path $repo 'Cargo.toml') -Raw
$version = [regex]::Match($manifest, '(?m)^version = "([^"]+)"').Groups[1].Value
if (-not $version) { throw 'Could not read workspace version' }

$exe = Join-Path $BinaryDir 'omg.exe'
$binaryVersion = (& $exe --version).Trim()
if ($LASTEXITCODE -ne 0 -or $binaryVersion -ne "omg $version") {
    throw "Release binary reports '$binaryVersion', workspace version is $version. Build the release first."
}

# Stage exactly what omg.iss packages.
$stage = Join-Path $repo 'target/installer-stage'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force (Join-Path $stage 'docs'), (Join-Path $stage 'examples'), (Join-Path $stage 'completions') | Out-Null
Copy-Item $exe $stage
Copy-Item (Join-Path $repo 'LICENSE'), (Join-Path $repo 'README.md'), (Join-Path $repo 'CHANGELOG.md') $stage
Copy-Item (Join-Path $repo 'docs/platforms.md') (Join-Path $stage 'docs')
Copy-Item (Join-Path $repo 'examples/*.json') (Join-Path $stage 'examples')
foreach ($shell in 'bash', 'zsh', 'fish', 'powershell', 'elvish') {
    & $exe completions $shell | Set-Content -Encoding ascii (Join-Path $stage "completions/omg.$shell")
    if ($LASTEXITCODE -ne 0) { throw "completions $shell failed" }
}

New-Item -ItemType Directory -Force $OutputDir | Out-Null
& $Compiler "/DAppVersion=$version" "/DSourceDir=$stage" "/DOutputDir=$OutputDir" (Join-Path $PSScriptRoot 'omg.iss')
if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed' }
