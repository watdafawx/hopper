# Puts a release on the update mirror (a Cloudflare R2 bucket): the release
# files, then latest.json, a manifest signed with the mirror key. Hopper and
# Hopper Server ask the mirror before GitHub and fall back to GitHub whenever
# latest.json doesn't verify (crates/hopper-core/src/updmirror.rs, used by
# selfupdate.rs and crates/hopperd/src/autoupdate.rs). The release workflows
# run it after each release; it also works by hand for a past tag:
#
#   ./scripts/publish-mirror.ps1 -Tag v0.105.3            # zip + notes from the GitHub release
#   ./scripts/publish-mirror.ps1 -Tag v0.105.3 -Zip dist\hopper-0.105.3-win64.zip
#   ./scripts/publish-mirror.ps1 -Tag v0.105.3 -DryRun    # everything but the upload
#   ./scripts/publish-mirror.ps1 -Product hopperd -Tag hopperd-v0.86.2
#   ./scripts/publish-mirror.ps1 -Product hopperd -Tag hopperd-v0.86.2 -Dir dist -NotesFile notes.md -DryRun
#
# Hopper desktop (folder hopper/): one zip; manifest version, published,
# notes, file, size, sha256. Hopper Server (folder hopperd/): its three
# downloads; manifest version, published, notes, files: [{asset, file, size,
# sha256}].
#
# Env: MIRROR_SIGNING_KEY (the ed25519 private key, PKCS8 PEM text); to
# upload also R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, R2_ENDPOINT, R2_BUCKET.
# Needs OpenSSL 3 (Git for Windows ships it), gh unless the files and
# -NotesFile are given, and the AWS CLI to upload.
#
# Pruning: after latest.json is up, prune-mirror.ps1 deletes this product's
# release files older than the newest -Keep versions (default 3); clients never
# read them (older versions come from GitHub). The R2 token must be allowed to
# delete objects. A prune failure only warns: the release is already published.
# -NoPrune skips it; -DryRun never prunes.

param(
    [Parameter(Mandatory)][string]$Tag,
    [ValidateSet('hopper', 'hopperd')][string]$Product = 'hopper',
    # Hopper desktop's release zip; default: downloaded from the GitHub release.
    [string]$Zip,
    # The folder holding Hopper Server's three downloads; default: downloaded
    # from the GitHub release.
    [string]$Dir,
    # The notes as a file; default: the GitHub release's body.
    [string]$NotesFile,
    [string]$Repo = 'watdafawx/hopper',
    # How many versions of this product stay on the mirror.
    [ValidateRange(1, 1000)][int]$Keep = 3,
    [switch]$NoPrune,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

if ($Product -eq 'hopper') {
    if ($Tag -notmatch '^v(\d+\.\d+\.\d+)$') { throw "Expected a Hopper desktop tag like v1.2.3, got $Tag" }
    $version = $Matches[1]
    $assets = @('win64.zip')
    $names = @("hopper-$version-win64.zip")
} else {
    if ($Tag -notmatch '^hopperd-v(\d+\.\d+\.\d+)$') { throw "Expected a Hopper Server tag like hopperd-v1.2.3, got $Tag" }
    $version = $Matches[1]
    # The same names hopperd's asset_suffix picks.
    $assets = @('windows-x64.zip', 'linux-x64.tar.gz', 'linux-arm64.tar.gz')
    $names = $assets | ForEach-Object { "hopperd-$version-$_" }
}
if (-not $env:MIRROR_SIGNING_KEY) { throw 'MIRROR_SIGNING_KEY is not set' }

$openssl = (Get-Command openssl -ErrorAction SilentlyContinue).Source
if (-not $openssl -and $env:ProgramFiles) { $openssl = Join-Path $env:ProgramFiles 'Git\usr\bin\openssl.exe' }
if (-not $openssl -or -not (Test-Path $openssl)) { throw 'OpenSSL not found (install Git for Windows or put openssl on PATH)' }

$work = Join-Path ([IO.Path]::GetTempPath()) "hopper-mirror-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null
try {
    # The release files, by the names the apps fall back to on GitHub.
    if ($Product -eq 'hopper') {
        if (-not $Zip) {
            gh release download $Tag --repo $Repo --pattern $names[0] --dir $work
            $Zip = Join-Path $work $names[0]
        }
        $Zip = (Resolve-Path $Zip).Path
        if ((Split-Path $Zip -Leaf) -ne $names[0]) { throw "Expected the zip to be named $($names[0]), got $Zip" }
        $files = @($Zip)
    } else {
        if (-not $Dir) {
            $Dir = Join-Path $work 'files'
            foreach ($n in $names) { gh release download $Tag --repo $Repo --pattern $n --dir $Dir }
        }
        $files = $names | ForEach-Object {
            $p = Join-Path $Dir $_
            if (-not (Test-Path $p)) { throw "Missing $_ in $Dir" }
            (Resolve-Path $p).Path
        }
    }

    if ($NotesFile) {
        $notes = Get-Content -Raw $NotesFile
        $published = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    } else {
        $notes = (gh release view $Tag --repo $Repo --json body --jq .body) -join "`n"
        $published = gh release view $Tag --repo $Repo --json publishedAt --jq .publishedAt
    }

    $entries = @(for ($i = 0; $i -lt $files.Count; $i++) {
        [ordered]@{
            asset  = $assets[$i]
            file   = $names[$i]
            size   = (Get-Item $files[$i]).Length
            sha256 = (Get-FileHash -Algorithm SHA256 $files[$i]).Hash.ToLowerInvariant()
        }
    })
    $manifest = [ordered]@{ version = $version; published = $published; notes = "$notes".Trim() }
    if ($Product -eq 'hopper') {
        $manifest.file = $entries[0].file
        $manifest.size = $entries[0].size
        $manifest.sha256 = $entries[0].sha256
    } else {
        $manifest.files = @($entries)
    }
    $manifest = $manifest | ConvertTo-Json -Compress -Depth 4
    $manifestPath = Join-Path $work 'manifest.json'
    [IO.File]::WriteAllBytes($manifestPath, [Text.Encoding]::UTF8.GetBytes($manifest))

    # Sign the exact bytes, and check the key is the one the apps trust.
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
    $src = Get-Content -Raw (Join-Path $PSScriptRoot '../crates/hopper-core/src/updmirror.rs')
    $trusted = [regex]::Match($src, 'pub const KEY: &str = "([^"]+)"').Groups[1].Value
    if ($pubB64 -ne $trusted) {
        $msg = "MIRROR_SIGNING_KEY's public key ($pubB64) isn't the apps' mirror KEY ($trusted): they would ignore this manifest"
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
        "Dry run: would upload $($names -join ', '), then latest.json, to the bucket's $Product/ folder."
        'Manifest:'
        $manifest | ConvertFrom-Json | ConvertTo-Json -Depth 4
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
        $dest = "s3://$($env:R2_BUCKET)/$Product"
        # The files first: latest.json must never name a file that isn't there.
        for ($i = 0; $i -lt $files.Count; $i++) {
            $type = if ($names[$i].EndsWith('.zip')) { 'application/zip' } else { 'application/gzip' }
            aws s3 cp $files[$i] "$dest/$($names[$i])" --endpoint-url $env:R2_ENDPOINT --content-type $type --only-show-errors
        }
        # no-cache: Cloudflare must never serve an old manifest.
        aws s3 cp $latestPath "$dest/latest.json" --endpoint-url $env:R2_ENDPOINT --content-type application/json --cache-control no-cache --only-show-errors
        "Mirror: $Product $version published."
    } finally {
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    }
    # After latest.json, so it never names a deleted file. Never fails the release.
    if (-not $NoPrune) {
        try {
            $global:LASTEXITCODE = 0
            & (Join-Path $PSScriptRoot 'prune-mirror.ps1') -Product $Product -Keep $Keep
            if ($LASTEXITCODE -ne 0) { Write-Warning "Mirror: $Product was not pruned (exit $LASTEXITCODE); the release is published." }
        } catch {
            Write-Warning "Mirror: pruning $Product failed, the release is published anyway: $_"
        }
    }
} finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
