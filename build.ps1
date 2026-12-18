# AlpSearch derleme betiği: cargo build --release ve AlpSearch.exe kopyası
param([string]$Version = "")
$ErrorActionPreference = "Continue"
Set-Location $PSScriptRoot
if ($Version) {
    $toml = Get-Content Cargo.toml -Raw -Encoding UTF8
    $toml = ([regex]'(?m)^version = "[^"]+"').Replace($toml, "version = `"$Version`"", 1)  # yalnizca [package] surumu
    [System.IO.File]::WriteAllText((Join-Path $PSScriptRoot 'Cargo.toml'), $toml, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "Sürüm $Version olarak ayarlandı."
}
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build başarısız" }
Copy-Item "target\release\alpsearch.exe" "$PSScriptRoot\AlpSearch.exe" -Force
$v = (Get-Item "$PSScriptRoot\AlpSearch.exe").VersionInfo.ProductVersion
Write-Host "Hazır: $PSScriptRoot\AlpSearch.exe ($v)"
