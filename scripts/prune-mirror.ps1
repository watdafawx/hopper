# Prunes the update mirror (a Cloudflare R2 bucket, see publish-mirror.ps1):
# keeps the newest -Keep versions of one product and deletes the older release
# files. Clients only ever read <product>/latest.json and the file it names;
# older versions and "Roll back to X" come from GitHub, so old mirror files are
# never read. publish-mirror.ps1 runs this after each upload; by hand:
#
#   ./scripts/prune-mirror.ps1 -Product hopper -DryRun     # show what would go
#   ./scripts/prune-mirror.ps1 -Product hopper
#   ./scripts/prune-mirror.ps1 -Product hopperd -Keep 5
#
# Only objects named exactly like the files publish-mirror.ps1 writes
# (hopper-<v>-win64.zip; hopperd-<v>-{windows-x64.zip,linux-x64.tar.gz,
# linux-arm64.tar.gz}) are ever deleted, a version's files together, oldest
# versions first (numeric semver order). latest.json and every other object
# stay. When latest.json is missing, unreadable, or names a version outside the
# kept ones, nothing is deleted: a warning, exit code 3.
#
# Env: R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, R2_ENDPOINT, R2_BUCKET (the token
# must be allowed to delete objects). Needs the AWS CLI.

param(
    [ValidateSet('hopper', 'hopperd')][string]$Product = 'hopper',
    [ValidateRange(1, 1000)][int]$Keep = 3,
    # Print what would be kept and deleted; delete nothing.
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'

# The names publish-mirror.ps1 uploads; anything else is not ours to delete.
$script:ReleasePatterns = @{
    hopper  = '^hopper/hopper-(?<v>\d{1,9}\.\d{1,9}\.\d{1,9})-win64\.zip\z'
    hopperd = '^hopperd/hopperd-(?<v>\d{1,9}\.\d{1,9}\.\d{1,9})-(?:windows-x64\.zip|linux-x64\.tar\.gz|linux-arm64\.tar\.gz)\z'
}

# Decides what to keep and delete. $Objects: the listing under "<Product>/",
# items with Key and Size. $LatestJson: the text of <Product>/latest.json, or
# $null. Pure: no I/O. Returns Abort, Reason, KeptVersions, Keep, Delete; on
# Abort, Delete is empty.
function Get-MirrorPrunePlan {
    param(
        [Parameter(Mandatory)][ValidateSet('hopper', 'hopperd')][string]$Product,
        [AllowNull()][object[]]$Objects,
        [AllowNull()][string]$LatestJson,
        [int]$Keep = 3
    )
    $Objects = @($Objects | Where-Object { $_ })
    $abort = {
        param($why)
        [pscustomobject]@{ Abort = $true; Reason = $why; KeptVersions = @(); Keep = $Objects; Delete = @() }
    }
    if ($Keep -lt 1) { return & $abort "Keep must be at least 1, got $Keep" }
    if (-not ($Objects | Where-Object { $_.Key -ceq "$Product/latest.json" })) {
        return & $abort "$Product/latest.json is not in the bucket"
    }
    if ([string]::IsNullOrWhiteSpace($LatestJson)) { return & $abort "$Product/latest.json could not be read" }

    # Which version latest.json names; its signature is the apps' business.
    try {
        $latest = $LatestJson | ConvertFrom-Json -ErrorAction Stop
        $manifest = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String([string]$latest.manifest)) |
            ConvertFrom-Json -ErrorAction Stop
        $latestVersion = [string]$manifest.version
    } catch {
        return & $abort "$Product/latest.json is not a readable manifest ($($_.Exception.Message))"
    }
    if ($latestVersion -cnotmatch '^\d{1,9}\.\d{1,9}\.\d{1,9}\z') {
        return & $abort "$Product/latest.json names the version '$latestVersion', which isn't x.y.z"
    }

    $byVersion = @{}
    foreach ($o in $Objects) {
        $m = [regex]::Match([string]$o.Key, $script:ReleasePatterns[$Product], 'CultureInvariant')
        if (-not $m.Success) { continue }
        $v = $m.Groups['v'].Value
        if (-not $byVersion.ContainsKey($v)) { $byVersion[$v] = [System.Collections.Generic.List[object]]::new() }
        $byVersion[$v].Add($o)
    }
    # Numeric order: 0.99.0 < 0.100.0.
    $ordered = @($byVersion.Keys | Sort-Object { [version]$_ } -Descending)
    $kept = @($ordered | Select-Object -First $Keep)
    if (-not ($kept | Where-Object { [version]$_ -eq [version]$latestVersion })) {
        return & $abort "latest.json names $latestVersion, which isn't among the newest $Keep versions in the bucket ($($kept -join ', '))"
    }

    $keepObjects = [System.Collections.Generic.List[object]]::new()
    $deleteObjects = [System.Collections.Generic.List[object]]::new()
    foreach ($o in $Objects) {
        $m = [regex]::Match([string]$o.Key, $script:ReleasePatterns[$Product], 'CultureInvariant')
        if ($m.Success -and ($m.Groups['v'].Value -notin $kept)) { $deleteObjects.Add($o) } else { $keepObjects.Add($o) }
    }
    [pscustomobject]@{
        Abort = $false; Reason = ''; KeptVersions = $kept; Keep = $keepObjects.ToArray(); Delete = $deleteObjects.ToArray()
    }
}

function Format-MirrorSize {
    param([long]$Bytes)
    $inv = [cultureinfo]::InvariantCulture
    if ($Bytes -ge 1GB) { return ($Bytes / 1GB).ToString('N1', $inv) + ' GB' }
    if ($Bytes -ge 1MB) { return ($Bytes / 1MB).ToString('N1', $inv) + ' MB' }
    if ($Bytes -ge 1KB) { return ($Bytes / 1KB).ToString('N1', $inv) + ' KB' }
    "$Bytes B"
}

# Dot-sourced (by the tests): only the functions above.
if ($MyInvocation.InvocationName -eq '.') { return }

# aws, failing on a non-zero exit (works for the real CLI and for a script shim).
function Invoke-Aws {
    $global:LASTEXITCODE = 0
    $out = aws @args
    if ($LASTEXITCODE -ne 0) { throw "aws $($args[0..1] -join ' ') failed (exit $LASTEXITCODE)" }
    $out
}

foreach ($v in 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY', 'R2_ENDPOINT', 'R2_BUCKET') {
    if (-not [Environment]::GetEnvironmentVariable($v)) { throw "$v is not set" }
}
$awsEnv = @{
    AWS_ACCESS_KEY_ID                = $env:R2_ACCESS_KEY_ID
    AWS_SECRET_ACCESS_KEY            = $env:R2_SECRET_ACCESS_KEY
    AWS_DEFAULT_REGION               = 'auto'
    # R2 doesn't take every checksum newer AWS CLIs add by default.
    AWS_REQUEST_CHECKSUM_CALCULATION = 'when_required'
    AWS_RESPONSE_CHECKSUM_VALIDATION = 'when_required'
}
$saved = @{}
foreach ($k in $awsEnv.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $awsEnv[$k]) }
$work = Join-Path ([IO.Path]::GetTempPath()) "hopper-prune-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null
try {
    $bucket = $env:R2_BUCKET
    $endpoint = $env:R2_ENDPOINT

    # The CLI follows the 1000-object pages itself.
    $listing = (Invoke-Aws s3api list-objects-v2 --bucket $bucket --prefix "$Product/" --endpoint-url $endpoint --output json) -join "`n"
    $objects = @()
    if (-not [string]::IsNullOrWhiteSpace($listing)) {
        $objects = @(($listing | ConvertFrom-Json).Contents | Where-Object { $_ } |
            ForEach-Object { [pscustomobject]@{ Key = [string]$_.Key; Size = [long]$_.Size } })
    }

    $latestJson = $null
    $latestPath = Join-Path $work 'latest.json'
    try {
        Invoke-Aws s3 cp "s3://$bucket/$Product/latest.json" $latestPath --endpoint-url $endpoint --only-show-errors | Out-Null
        if (Test-Path $latestPath) { $latestJson = Get-Content -Raw $latestPath }
    } catch { $latestJson = $null }

    $plan = Get-MirrorPrunePlan -Product $Product -Objects $objects -LatestJson $latestJson -Keep $Keep
    if ($plan.Abort) {
        Write-Warning "Mirror: not pruning ${Product}: $($plan.Reason)"
        exit 3
    }

    $freed = [long](($plan.Delete | Measure-Object -Property Size -Sum).Sum)
    $kept = $plan.KeptVersions -join ', '
    if ($DryRun) {
        foreach ($o in $plan.Keep) { "keep    $($o.Key)  ($(Format-MirrorSize $o.Size))" }
        foreach ($o in $plan.Delete) { "delete  $($o.Key)  ($(Format-MirrorSize $o.Size))" }
        "Mirror: dry run, would prune ${Product}: keep $kept; delete $($plan.Delete.Count) files, free $(Format-MirrorSize $freed)"
        return
    }
    if ($plan.Delete.Count -eq 0) {
        "Mirror: $Product has nothing to prune; kept $kept"
        return
    }

    $keys = @($plan.Delete | ForEach-Object { $_.Key })
    for ($i = 0; $i -lt $keys.Count; $i += 1000) {
        $batch = @($keys[$i..([Math]::Min($i + 999, $keys.Count - 1))])
        $body = [ordered]@{ Objects = @($batch | ForEach-Object { @{ Key = $_ } }); Quiet = $true } | ConvertTo-Json -Compress -Depth 4
        $bodyPath = Join-Path $work 'delete.json'
        [IO.File]::WriteAllText($bodyPath, $body, [Text.UTF8Encoding]::new($false))
        $res = (Invoke-Aws s3api delete-objects --bucket $bucket --delete "file://$bodyPath" --endpoint-url $endpoint --output json) -join "`n"
        if (-not [string]::IsNullOrWhiteSpace($res)) {
            $errors = @(($res | ConvertFrom-Json).Errors | Where-Object { $_ })
            if ($errors.Count) { throw "The bucket refused to delete $($errors.Count) objects (first: $($errors[0].Key): $($errors[0].Code))" }
        }
    }
    "Mirror: pruned ${Product}: kept $kept; deleted $($keys.Count) files, freed $(Format-MirrorSize $freed)"
} finally {
    foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
