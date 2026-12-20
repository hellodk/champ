# Champ Windows install helper (download release tarball from GitHub).
# Usage: irm https://raw.githubusercontent.com/OWNER/REPO/master/scripts/install.ps1 | iex
param(
  [string]$Version = ""
)

$ErrorActionPreference = "Stop"
$repo = if ($env:CHAMP_GITHUB_REPO) { $env:CHAMP_GITHUB_REPO } else { "hellodk/champ" }
$target = "x86_64-pc-windows-msvc"

if (-not $Version) {
  $latest = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest"
  $Version = $latest.tag_name.TrimStart("v")
}

$base = "champ-$Version-$target"
$url = "https://github.com/$repo/releases/download/v$Version/$base.tar.gz"
$shaUrl = "$url.sha256"

$tmpdir = Join-Path $env:TEMP "champ-install-$Version"
New-Item -ItemType Directory -Force -Path $tmpdir | Out-Null
$archive = Join-Path $tmpdir "$base.tar.gz"
Invoke-WebRequest -Uri $url -OutFile $archive
Invoke-WebRequest -Uri $shaUrl -OutFile ($archive + ".sha256")

$installDir = Join-Path $env:USERPROFILE ".champ\bin"
New-Item -ItemType Directory -Force -Path $installDir | Out-Null

tar -xzf $archive -C $tmpdir
Copy-Item (Join-Path $tmpdir "champ.exe") (Join-Path $installDir "champ.exe") -Force

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath -notlike "*$installDir*") {
  [Environment]::SetEnvironmentVariable("Path", "$userPath;$installDir", "User")
}

Write-Host "Installed champ $Version to $installDir"
Write-Host "Open a new terminal, then run: champ setup --yes --ollama"