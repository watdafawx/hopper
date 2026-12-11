# Puts a Hopper desktop release on the update mirror (a Cloudflare R2
# bucket): the release zip, then latest.json, a manifest signed with the
# mirror key. Hopper asks the mirror before GitHub and falls back to GitHub
# whenever latest.json doesn't verify (crates/hopper-core/src/selfupdate.rs).
# The release workflow runs it after each release; it also works by hand
# for a past tag:
#
#   ./scripts/publish-mirror.ps1 -Tag v0.105.3            # zip + notes from the GitHub release
#   ./scripts/publish-mirror.ps1 -Tag v0.105.3 -Zip dist\hopper-0.105.3-win64.zip
#   ./scripts/publish-mirror.ps1 -Tag v0.105.3 -DryRun    # everything but the upload
#
# Env: MIRROR_SIGNING_KEY (the ed25519 private key, PKCS8 PEM text); to
# upload also R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, R2_ENDPOINT, R2_BUCKET.
# Needs OpenSSL 3 (Git for Windows ships it), gh unless -Zip and -NotesFile
# are given, and the AWS CLI to upload.

param(
    [Parameter(Mandatory)][string]$Tag,
    # The release zip; default: downloaded from the GitHub release.
    [string]$Zip,
    # The notes as a file; default: the GitHub release's body.
    [string]$NotesFile,
    [string]$Repo = 'watdafawx/hopper',
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

if ($Tag -notmatch '^v(\d+\.\d+\.\d+)$') { throw "Expected a Hopper desktop tag like v1.2.3, got $Tag" }
$version = $Matches[1]
$file = "hopper-$version-win64.zip"
if (-not $env:MIRROR_SIGNING_KEY) { throw 'MIRROR_SIGNING_KEY is not set' }

$openssl = (Get-Command openssl -ErrorAction SilentlyContinue).Source
if (-not $openssl) { $openssl = Join-Path $env:ProgramFiles 'Git\usr\bin\openssl.exe' }
if (-not (Test-Path $openssl)) { throw 'OpenSSL not found (install Git for Windows or put openssl on PATH)' }

$work = Join-Path ([IO.Path]::GetTempPath()) "hopper-mirror-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null
try {
    if (-not $Zip) {
        gh release download $Tag --repo $Repo --pattern $file --dir $work
        $Zip = Join-Path $work $file
    }
    $Zip = (Resolve-Path $Zip).Path
    # Hopper falls back to this name on GitHub, so it must be the release's.
    if ((Split-Path $Zip -Leaf) -ne $file) { throw "Expected the zip to be named $file, got $Zip" }

    if ($NotesFile) {
        $notes = Get-Content -Raw $NotesFile
        $published = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    } else {
        $notes = (gh release view $Tag --repo $Repo --json body --jq .body) -join "`n"
        $published = gh release view $Tag --repo $Repo --json publishedAt --jq .publishedAt
    }

    $manifest = [ordered]@{
        version   = $version
        published = $published
        notes     = "$notes".Trim()
        file      = $file
        size      = (Get-Item $Zip).Length
        sha256    = (Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLowerInvariant()
    } | ConvertTo-Json -Compress
    $manifestPath = Join-Path $work 'manifest.json'
    [IO.File]::WriteAllBytes($manifestPath, [Text.Encoding]::UTF8.GetBytes($manifest))

    # Sign the exact bytes, and check the key is the one Hopper trusts.
    $key = Join-Path $work 'key.pem'
    [IO.File]::WriteAllText($key, $env:MIRROR_SIGNING_KEY)
    $sig = Join-Path $work 'manifest.sig'
    $pub = Join-Path $work 'pub.der'
    & $openssl pkeyutl -sign -inkey $key -rawin -in $manifestPath -out $sig
    & $openssl pkey -in $key -pubout -outform DER -out $pub
    Remove-Item $key
    & $openssl pkeyutl -verify -pubin -inkey $pub -keyform DER -rawin -in $manifestPath -sigfile $sig | Out-Null
    $pubBytes = [IO.File]::ReadAllBytes($pub)
    $pubB64 = [Convert]::ToBase64String($pubBytes[($pubBytes.Length - 32)..($pubBytes.Length - 1)])
    $src = Get-Content -Raw (Join-Path $PSScriptRoot '..\crates\hopper-core\src\selfupdate.rs')
    $trusted = [regex]::Match($src, 'pub const MIRROR_KEY: &str = "([^"]+)"').Groups[1].Value
    if ($pubB64 -ne $trusted) {
        $msg = "MIRROR_SIGNING_KEY's public key ($pubB64) isn't Hopper's MIRROR_KEY ($trusted): Hopper would ignore this manifest"
        if ($DryRun) { Write-Warning $msg } else { throw $msg }
    }

    # One file: a half-done upload can't pair a manifest with another signature.
    $latest = [ordered]@{
        manifest  = [Convert]::ToBase64String([IO.File]::ReadAllBytes($manifestPath))
        signature = [Convert]::ToBase64String([IO.File]::ReadAllBytes($sig))
    } | ConvertTo-Json -Compress
    $latestPath = Join-Path $work 'latest.json'
    [IO.File]::WriteAllBytes($latestPath, [Text.Encoding]::UTF8.GetBytes($latest))

    if ($DryRun) {
        "Dry run: would upload $file ($((Get-Item $Zip).Length) bytes), then latest.json, to the bucket's hopper/ folder."
        'Manifest:'
        $manifest | ConvertFrom-Json | ConvertTo-Json
        'latest.json:'
        $latest
        return
    }

    foreach ($v in 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY', 'R2_ENDPOINT', 'R2_BUCKET') {
        if (-not [Environment]::GetEnvironmentVariable($v)) { throw "$v is not set" }
    }
    $aws = @{
        AWS_ACCESS_KEY_ID                 = $env:R2_ACCESS_KEY_ID
        AWS_SECRET_ACCESS_KEY             = $env:R2_SECRET_ACCESS_KEY
        AWS_DEFAULT_REGION                = 'auto'
        # R2 doesn't take every checksum newer AWS CLIs add by default.
        AWS_REQUEST_CHECKSUM_CALCULATION  = 'when_required'
        AWS_RESPONSE_CHECKSUM_VALIDATION  = 'when_required'
    }
    $saved = @{}
    foreach ($k in $aws.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $aws[$k]) }
    try {
        $dest = "s3://$($env:R2_BUCKET)/hopper"
        # The zip first: latest.json must never name a file that isn't there.
        aws s3 cp $Zip "$dest/$file" --endpoint-url $env:R2_ENDPOINT --content-type application/zip --only-show-errors
        # no-cache: Cloudflare must never serve an old manifest.
        aws s3 cp $latestPath "$dest/latest.json" --endpoint-url $env:R2_ENDPOINT --content-type application/json --cache-control no-cache --only-show-errors
        "Mirror: Hopper $version published."
    } finally {
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    }
} finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
