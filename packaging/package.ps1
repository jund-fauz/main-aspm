# Builds ASPM and packs it into an MSIX (same flow as Lirih).
#
# Two versions (see notes/compatibility.md):
#   private = Cargo.toml version, bumped on every change
#   public  = PUBLIC_VERSION, what the Store shows; bumped only for a Store upload
#
#   Store upload (unsigned; the Store signs it; public version) -> dist\ASPM_<public>_x64.msix
#     .\packaging\package.ps1
#     (identity defaults below come from Partner Center > ASPM > Product identity)
#
#   Local test install (self-signed; private version) -> dist\ASPM_<private>_x64_test.msix
#     .\packaging\package.ps1 -Sign
#     then once, as admin: Import-Certificate -FilePath dist\ASPMTest.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
#
#   The two builds differ (the Store build carries its public version), so each one compiles.
#   -SkipBuild   reuse target\release\aspm.exe; refused if it was built for the other kind
param(
    [string]$IdentityName = "JundFauz.ASPM",
    # Store identity from Partner Center > ASPM > Product identity
    [string]$Publisher = "CN=ED3365CF-85D9-4F71-B6D8-7B30D30F92F0",
    [string]$PublisherDisplayName = "JundFauz",
    [string]$Version = "",
    [switch]$Sign,
    [switch]$SkipBuild
)
$ErrorActionPreference = "Stop"
$Root = Split-Path $PSScriptRoot -Parent
$Dist = Join-Path $Root "dist"
$Layout = Join-Path $Dist "layout"
$Tools = Join-Path $Root ".tools"

# --- versions (MSIX needs 4 parts): private from Cargo.toml, public from PUBLIC_VERSION ---
$m = Select-String -Path (Join-Path $Root "Cargo.toml") -Pattern '^version\s*=\s*"(\d+\.\d+\.\d+)"' | Select-Object -First 1
$PrivateVersion = $m.Matches[0].Groups[1].Value
$PublicVersion = (Get-Content (Join-Path $Root "PUBLIC_VERSION") -Raw).Trim()
if ($PublicVersion -notmatch '^\d+\.\d+\.\d+$') { throw "PUBLIC_VERSION must hold x.y.z, got '$PublicVersion'" }
# The Store build carries its public version; the test build is a plain local build
$BuiltFor = if ($Sign) { "" } else { $PublicVersion }
if (-not $Version) { $Version = "$(if ($Sign) { $PrivateVersion } else { $PublicVersion }).0" }
Write-Host "ASPM $Version  (private $PrivateVersion, public $PublicVersion; $IdentityName / $Publisher)"

# --- Windows SDK build tools (makeappx, makepri, signtool) from NuGet ---
function Get-SdkBin {
    $bin = Get-ChildItem $Tools -Recurse -Filter makeappx.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.DirectoryName -match '\\x64$' } | Select-Object -First 1
    if ($bin) { return $bin.DirectoryName }
    New-Item -ItemType Directory -Force $Tools | Out-Null
    $idx = Invoke-RestMethod "https://api.nuget.org/v3-flatcontainer/microsoft.windows.sdk.buildtools/index.json"
    $v = ($idx.versions | Where-Object { $_ -notmatch '-' })[-1]
    $nupkg = Join-Path $Tools "buildtools.$v.zip"
    Write-Host "Downloading Microsoft.Windows.SDK.BuildTools $v ..."
    Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/microsoft.windows.sdk.buildtools/$v/microsoft.windows.sdk.buildtools.$v.nupkg" -OutFile $nupkg -UseBasicParsing
    Expand-Archive $nupkg (Join-Path $Tools "buildtools") -Force
    Remove-Item $nupkg
    $bin = Get-ChildItem $Tools -Recurse -Filter makeappx.exe | Where-Object { $_.DirectoryName -match '\\x64$' } | Select-Object -First 1
    return $bin.DirectoryName
}
$Sdk = Get-SdkBin
$MakeAppx = Join-Path $Sdk "makeappx.exe"
$MakePri = Join-Path $Sdk "makepri.exe"
$SignTool = Join-Path $Sdk "signtool.exe"

# What the last build here was made for: the public version (Store) or empty (test build)
$BuiltForFile = Join-Path $Root "target\release\aspm.public-version"

# --- build (GNU toolchain from rust-toolchain.toml; needs MinGW's dlltool) ---
if (-not $SkipBuild) {
    $mingw = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Recurse -Filter dlltool.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($mingw) { $env:Path = "$($mingw.DirectoryName);$env:Path" }
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
    Push-Location $Root
    # src/compat.rs reads it with option_env!, and cargo rebuilds when it changes
    if ($BuiltFor) { $env:ASPM_PUBLIC_VERSION = $BuiltFor } else { Remove-Item Env:ASPM_PUBLIC_VERSION -ErrorAction SilentlyContinue }
    # cargo logs progress on stderr; PowerShell 5.1 would treat that as an error under "Stop"
    $ErrorActionPreference = "Continue"
    cmd /c "cargo build --release 2>&1" | ForEach-Object { "$_" } | Select-Object -Last 3
    $ErrorActionPreference = "Stop"
    Remove-Item Env:ASPM_PUBLIC_VERSION -ErrorAction SilentlyContinue
    if ($LASTEXITCODE -ne 0) { Pop-Location; throw "cargo build failed" }
    Pop-Location
    [IO.File]::WriteAllText($BuiltForFile, $BuiltFor)
} else {
    $was = if (Test-Path $BuiltForFile) { "$(Get-Content $BuiltForFile -Raw)".Trim() } else { $null }
    if ($was -ne $BuiltFor) {
        throw "target\release\aspm.exe was not built for this package ($(if ($Sign) { 'test' } else { 'Store' })); run without -SkipBuild"
    }
}

# --- assets (regenerate if missing) ---
$Assets = Join-Path $PSScriptRoot "Assets"
if (-not (Test-Path (Join-Path $Assets "Square44x44Logo.scale-100.png"))) { & (Join-Path $PSScriptRoot "make-icons.ps1") }

# --- layout ---
if (Test-Path $Layout) { Remove-Item $Layout -Recurse -Force }
New-Item -ItemType Directory -Force (Join-Path $Layout "Assets") | Out-Null
Copy-Item (Join-Path $Root "target\release\aspm.exe") $Layout
# WinUI 3 windows need the icon as a file (AppWindow.SetIcon), not the exe resource
Copy-Item (Join-Path $Root "aspm.ico") $Layout
Copy-Item (Join-Path $Assets "*.png") (Join-Path $Layout "Assets")
$manifest = Get-Content (Join-Path $PSScriptRoot "AppxManifest.template.xml") -Raw -Encoding UTF8
$manifest = $manifest.Replace("{IDENTITY_NAME}", $IdentityName).Replace("{PUBLISHER}", [Security.SecurityElement]::Escape($Publisher)).
    Replace("{PUBLISHER_DISPLAY_NAME}", [Security.SecurityElement]::Escape($PublisherDisplayName)).Replace("{VERSION}", $Version)
[IO.File]::WriteAllText((Join-Path $Layout "AppxManifest.xml"), $manifest, (New-Object Text.UTF8Encoding $false))

# --- resources.pri (resolves scale-/targetsize- qualified assets) ---
$PriCfg = Join-Path $Dist "priconfig.xml"
& $MakePri createconfig /cf $PriCfg /dq en-US /pv 10.0.0 /o | Out-Null
& $MakePri new /pr $Layout /cf $PriCfg /mn (Join-Path $Layout "AppxManifest.xml") /of (Join-Path $Layout "resources.pri") /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makepri failed" }
Remove-Item $PriCfg

# --- pack ---
# Unsigned = Store upload; signed = local test build
$Msix = Join-Path $Dist $(if ($Sign) { "ASPM_${Version}_x64_test.msix" } else { "ASPM_${Version}_x64.msix" })
& $MakeAppx pack /d $Layout /p $Msix /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed" }

# --- optional self-signed signature for local testing (subject must equal the Publisher) ---
if ($Sign) {
    $cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object { $_.Subject -eq $Publisher -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date) } | Select-Object -First 1
    if (-not $cert) {
        $cert = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature -FriendlyName "ASPM test signing" `
            -CertStoreLocation Cert:\CurrentUser\My -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
    }
    Export-Certificate -Cert $cert -FilePath (Join-Path $Dist "ASPMTest.cer") | Out-Null
    & $SignTool sign /fd SHA256 /sha1 $cert.Thumbprint $Msix | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "signtool failed" }
    Write-Host "Signed with test cert $($cert.Thumbprint) -> dist\ASPMTest.cer"
}

$size = "{0:N1} MB" -f ((Get-Item $Msix).Length / 1MB)
Write-Host "OK: $Msix ($size)"
