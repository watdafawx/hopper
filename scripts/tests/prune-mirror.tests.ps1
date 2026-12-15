# Self-checking tests for scripts/prune-mirror.ps1 (and its call in
# publish-mirror.ps1). No bucket, no network: the end-to-end part puts a fake
# `aws` on PATH that works on a temp folder. Exits non-zero on any failure.
#
#   pwsh -NoProfile -File scripts/tests/prune-mirror.tests.ps1

$ErrorActionPreference = 'Stop'
$scripts = Resolve-Path (Join-Path $PSScriptRoot '..')
$pruneScript = Join-Path $scripts 'prune-mirror.ps1'
. $pruneScript   # only the functions: Get-MirrorPrunePlan, Format-MirrorSize

$script:failures = 0
$script:checks = 0
function Check([string]$name, $actual, $expected) {
    $script:checks++
    $a = ConvertTo-Json -Compress -Depth 5 -InputObject @($actual)
    $e = ConvertTo-Json -Compress -Depth 5 -InputObject @($expected)
    if ($a -ceq $e) { return }
    $script:failures++
    Write-Host "FAIL $name`n  expected $e`n  actual   $a" -ForegroundColor Red
}

function Obj([string]$key, [long]$size = 100) { [pscustomobject]@{ Key = $key; Size = $size } }
function Latest([string]$version) {
    $m = @{ version = $version; published = '2026-01-01T00:00:00Z'; notes = '' } | ConvertTo-Json -Compress
    @{ manifest = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($m)); signature = 'AAAA' } | ConvertTo-Json -Compress
}
function HopperFiles([string[]]$versions) { $versions | ForEach-Object { Obj "hopper/hopper-$_-win64.zip" } }
$serverAssets = 'windows-x64.zip', 'linux-x64.tar.gz', 'linux-arm64.tar.gz'
function ServerFiles([string[]]$versions) { foreach ($v in $versions) { foreach ($a in $serverAssets) { Obj "hopperd/hopperd-$v-$a" } } }
function Keys($objects) { @($objects | ForEach-Object { $_.Key }) }
function Plan($product, $objects, $latest, $keep = 3) {
    Get-MirrorPrunePlan -Product $product -Objects $objects -LatestJson $latest -Keep $keep
}

# --- the pure selection --------------------------------------------------------

# Semver order is numeric: 0.99.0 < 0.100.0 < 0.111.0 (a string sort gets this wrong).
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.99.0', '0.100.0', '0.111.0', '0.9.5', '0.110.2')) (Latest '0.111.0')
Check 'semver: kept versions' $p.KeptVersions @('0.111.0', '0.110.2', '0.100.0')
Check 'semver: deleted' (Keys $p.Delete | Sort-Object) @('hopper/hopper-0.9.5-win64.zip', 'hopper/hopper-0.99.0-win64.zip')
Check 'semver: not aborted' $p.Abort $false

# hopperd: a version's three downloads stay or go together.
$p = Plan hopperd (@(Obj 'hopperd/latest.json') + (ServerFiles '0.88.0', '0.90.1', '0.91.0', '0.92.0', '0.100.0')) (Latest '0.100.0')
Check 'hopperd: kept versions' $p.KeptVersions @('0.100.0', '0.92.0', '0.91.0')
Check 'hopperd: deletes both old versions, all 3 files each' (Keys $p.Delete | Sort-Object) @(
    'hopperd/hopperd-0.88.0-linux-arm64.tar.gz', 'hopperd/hopperd-0.88.0-linux-x64.tar.gz', 'hopperd/hopperd-0.88.0-windows-x64.zip',
    'hopperd/hopperd-0.90.1-linux-arm64.tar.gz', 'hopperd/hopperd-0.90.1-linux-x64.tar.gz', 'hopperd/hopperd-0.90.1-windows-x64.zip')
Check 'hopperd: keeps latest.json and 9 files' @($p.Keep).Count 10

# Unknown, odd and pre-release names are never touched; latest.json always stays.
$odd = 'hopper/notes.txt', 'hopper/hopper-0.50.0-win64.zip.bak', 'hopper/hopper-0.50.0-beta.1-win64.zip', 'hopper/hopper-0.50-win64.zip',
    'hopper/hopper-v0.50.0-win64.zip', 'hopper/HOPPER-0.50.0-win64.zip', 'hopper/old/hopper-0.50.0-win64.zip', 'hopper/hopper-0.50.0-win64.zip/',
    'hopper/hopper-1234567890.0.0-win64.zip', 'hopperd/hopperd-0.50.0-windows-x64.zip'
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.1.0', '0.2.0', '0.3.0', '0.4.0', '0.5.0') + ($odd | ForEach-Object { Obj $_ })) (Latest '0.5.0')
Check 'odd names: only the two old releases go' (Keys $p.Delete | Sort-Object) @('hopper/hopper-0.1.0-win64.zip', 'hopper/hopper-0.2.0-win64.zip')
Check 'odd names: all kept' (@(Keys $p.Keep) | Where-Object { $_ -in $odd }).Count $odd.Count
Check 'odd names: latest.json kept' ('hopper/latest.json' -in (Keys $p.Keep)) $true

# hopperd names are not hopper release files and vice versa.
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.1.0', '0.2.0', '0.3.0') + (Obj 'hopper/hopperd-0.0.1-windows-x64.zip')) (Latest '0.3.0') 1
Check 'a hopperd-named file under hopper/ is kept' ('hopper/hopperd-0.0.1-windows-x64.zip' -in (Keys $p.Keep)) $true

# Fewer versions than N: nothing to delete.
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.110.1', '0.111.0')) (Latest '0.111.0')
Check 'fewer than N: nothing deleted' @($p.Delete).Count 0
Check 'fewer than N: not aborted' $p.Abort $false
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.1.0', '0.2.0', '0.3.0')) (Latest '0.3.0')
Check 'exactly N: nothing deleted' @($p.Delete).Count 0

# latest.json names an older version than the newest listed, but within the kept ones.
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.108.0', '0.109.0', '0.110.0', '0.111.0')) (Latest '0.110.0')
Check 'latest older than newest: not aborted' $p.Abort $false
Check 'latest older than newest: newest kept' ('hopper/hopper-0.111.0-win64.zip' -in (Keys $p.Keep)) $true
Check 'latest older than newest: its own files kept' ('hopper/hopper-0.110.0-win64.zip' -in (Keys $p.Keep)) $true
Check 'latest older than newest: only the oldest goes' (Keys $p.Delete) @('hopper/hopper-0.108.0-win64.zip')

# latest.json names a version outside the kept ones, or one that isn't there: abort.
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.107.0', '0.108.0', '0.109.0', '0.110.0', '0.111.0')) (Latest '0.108.0')
Check 'latest outside the newest N: abort' $p.Abort $true
Check 'latest outside the newest N: deletes nothing' @($p.Delete).Count 0
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.108.0', '0.109.0', '0.110.0', '0.111.0')) (Latest '0.200.0')
Check 'latest names a version with no files: abort' $p.Abort $true
Check 'latest names a version with no files: deletes nothing' @($p.Delete).Count 0

# latest.json missing or unreadable: abort, delete nothing.
$files = HopperFiles '0.1.0', '0.2.0', '0.3.0', '0.4.0', '0.5.0'
$p = Plan hopper $files (Latest '0.5.0')
Check 'latest.json not in the listing: abort' $p.Abort $true
Check 'latest.json not in the listing: deletes nothing' @($p.Delete).Count 0
Check 'latest.json not in the listing: reason says so' ($p.Reason -match 'not in the bucket') $true
$withKey = @(Obj 'hopper/latest.json') + $files
foreach ($bad in @($null, '', '   ', 'not json', '{}', '{"manifest":"!!!"}', '{"manifest":"e30="}',
        (@{ manifest = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes('{"version":"banana"}')) } | ConvertTo-Json -Compress),
        (@{ manifest = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes('not json')) } | ConvertTo-Json -Compress))) {
    $p = Plan hopper $withKey $bad
    Check "unreadable latest.json '$bad': abort and delete nothing" @($p.Abort, @($p.Delete).Count) @($true, 0)
}

# A half-uploaded newest version (1 of 3 hopperd files) still counts as a version and keeps its files.
$objs = @(Obj 'hopperd/latest.json') + (ServerFiles '0.90.0', '0.91.0', '0.92.0') + (Obj 'hopperd/hopperd-0.93.0-linux-x64.tar.gz')
$p = Plan hopperd $objs (Latest '0.92.0')
Check 'half-uploaded newest: counts as a version' $p.KeptVersions @('0.93.0', '0.92.0', '0.91.0')
Check 'half-uploaded newest: its file kept' ('hopperd/hopperd-0.93.0-linux-x64.tar.gz' -in (Keys $p.Keep)) $true
Check 'half-uploaded newest: oldest 3 files go' @($p.Delete).Count 3
# ...and when it is the latest itself, just as well.
$p = Plan hopperd $objs (Latest '0.93.0')
Check 'half-uploaded latest: not aborted, oldest goes' @($p.Abort, @($p.Delete).Count) @($false, 3)

# Keep 1 keeps the latest only; a bad Keep aborts.
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.1.0', '0.2.0')) (Latest '0.2.0') 1
Check 'keep 1' (Keys $p.Delete) @('hopper/hopper-0.1.0-win64.zip')
$p = Plan hopper (@(Obj 'hopper/latest.json') + (HopperFiles '0.1.0', '0.2.0')) (Latest '0.2.0') 0
Check 'keep 0: abort' $p.Abort $true

# Sizes read the way the summary prints them.
Check 'size GB' (Format-MirrorSize 1503238554) '1.4 GB'
Check 'size MB' (Format-MirrorSize 5242880) '5.0 MB'
Check 'size B' (Format-MirrorSize 12) '12 B'

# --- the real script, with a fake aws ------------------------------------------

$root = Join-Path ([IO.Path]::GetTempPath()) "hopper-prune-test-$([guid]::NewGuid().ToString('N'))"
$bin = Join-Path $root 'bin'
$store = Join-Path $root 'store'   # the fake buckets: <store>/<bucket>/<key>
New-Item -ItemType Directory $bin, (Join-Path $store 'bkt') | Out-Null
$calls = Join-Path $root 'calls.log'
$pwshExe = (Get-Process -Id $PID).Path

# Emulates the calls prune-mirror.ps1 makes: s3api list-objects-v2, s3 cp (download),
# s3api delete-objects. Logs each call and the checksum env it ran with.
Set-Content -Path (Join-Path $bin 'aws.ps1') -Value @'
$a = $args
$root = $env:FAKE_AWS_STORE
function Arg($name) { $i = [array]::IndexOf($a, $name); if ($i -ge 0) { $a[$i + 1] } }
Add-Content -Path $env:FAKE_AWS_CALLS -Value "$($a[0]) $($a[1]) key=$env:AWS_ACCESS_KEY_ID region=$env:AWS_DEFAULT_REGION req=$env:AWS_REQUEST_CHECKSUM_CALCULATION res=$env:AWS_RESPONSE_CHECKSUM_VALIDATION endpoint=$(Arg '--endpoint-url')"
if ($env:FAKE_AWS_FAIL -eq "$($a[0]) $($a[1])") { [Console]::Error.WriteLine('fake aws: forced failure'); exit 255 }
switch ("$($a[0]) $($a[1])") {
    's3api list-objects-v2' {
        $base = Join-Path $root (Arg '--bucket'); $prefix = Arg '--prefix'
        $items = @(Get-ChildItem -Recurse -File $base -ErrorAction SilentlyContinue | ForEach-Object {
            $k = $_.FullName.Substring($base.Length + 1).Replace('\', '/')
            if ($k.StartsWith($prefix)) { @{ Key = $k; Size = $_.Length; LastModified = '2026-01-01T00:00:00.000Z' } }
        })
        if ($items.Count) { @{ Contents = $items } | ConvertTo-Json -Depth 4 -Compress }
        exit 0
    }
    's3 cp' {
        if ($a[2] -notmatch '^s3://([^/]+)/(.+)$') { [Console]::Error.WriteLine('fake aws: bad source'); exit 2 }
        $src = Join-Path (Join-Path $root $Matches[1]) $Matches[2]
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { [Console]::Error.WriteLine('fatal error: An error occurred (404) when calling the HeadObject operation: Key not found'); exit 1 }
        Copy-Item -LiteralPath $src -Destination $a[3]
        exit 0
    }
    's3api delete-objects' {
        $base = Join-Path $root (Arg '--bucket')
        $body = Get-Content -Raw (Arg '--delete').Substring('file://'.Length) | ConvertFrom-Json
        if ($body.Objects.Count -gt 1000) { exit 2 }
        $errs = @()
        foreach ($o in $body.Objects) {
            if ($env:FAKE_AWS_DENY_DELETE) { $errs += @{ Key = $o.Key; Code = 'AccessDenied'; Message = 'denied' }; continue }
            $p = Join-Path $base $o.Key
            if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p }
            Add-Content -Path $env:FAKE_AWS_CALLS -Value "deleted $($o.Key)"
        }
        if ($errs.Count) { @{ Errors = $errs } | ConvertTo-Json -Depth 4 -Compress } else { '{}' }
        exit 0
    }
    default { [Console]::Error.WriteLine("fake aws: unsupported call $($a -join ' ')"); exit 2 }
}
'@

function Reset-Bucket($files, $latestVersion) {
    $b = Join-Path $store 'bkt'
    Remove-Item -Recurse -Force $b -ErrorAction SilentlyContinue
    New-Item -ItemType Directory $b | Out-Null
    foreach ($f in $files) {
        $p = Join-Path $b $f
        New-Item -ItemType Directory (Split-Path $p) -Force | Out-Null
        [IO.File]::WriteAllBytes($p, [byte[]](1..10))
    }
    foreach ($product in 'hopper', 'hopperd') {
        if ($null -ne $latestVersion -and $latestVersion.ContainsKey($product)) {
            $p = Join-Path $b "$product/latest.json"
            New-Item -ItemType Directory (Split-Path $p) -Force | Out-Null
            [IO.File]::WriteAllText($p, (Latest $latestVersion[$product]))
        }
    }
    Remove-Item $calls -ErrorAction SilentlyContinue
}
function Bucket-Files { @(Get-ChildItem -Recurse -File (Join-Path $store 'bkt') | ForEach-Object { $_.FullName.Substring((Join-Path $store 'bkt').Length + 1).Replace('\', '/') } | Sort-Object) }
function Deleted-Calls { if (Test-Path $calls) { @(Get-Content $calls | Where-Object { $_ -like 'deleted *' }) } else { @() } }
function Run-Prune([string[]]$argList) {
    $out = & $pwshExe -NoProfile -File $pruneScript @argList 2>&1 | ForEach-Object { "$_" }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
}

$sepPath = [IO.Path]::PathSeparator
$oldEnv = @{}
foreach ($k in 'PATH', 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY', 'R2_ENDPOINT', 'R2_BUCKET', 'FAKE_AWS_STORE', 'FAKE_AWS_CALLS', 'FAKE_AWS_FAIL', 'FAKE_AWS_DENY_DELETE') {
    $oldEnv[$k] = [Environment]::GetEnvironmentVariable($k)
}
try {
    $env:PATH = "$bin$sepPath$env:PATH"
    $env:R2_ACCESS_KEY_ID = 'test-key-id'
    $env:R2_SECRET_ACCESS_KEY = 'test-secret'
    $env:R2_ENDPOINT = 'https://fake.example.invalid'
    $env:R2_BUCKET = 'bkt'
    $env:FAKE_AWS_STORE = $store
    $env:FAKE_AWS_CALLS = $calls
    $env:FAKE_AWS_FAIL = $null
    $env:FAKE_AWS_DENY_DELETE = $null

    $hopperAll = @('hopper/hopper-0.99.0-win64.zip', 'hopper/hopper-0.100.0-win64.zip', 'hopper/hopper-0.110.1-win64.zip',
        'hopper/hopper-0.110.2-win64.zip', 'hopper/hopper-0.111.0-win64.zip', 'hopper/readme.txt', 'hopperd/hopperd-0.1.0-windows-x64.zip')
    $hopperLatest = @{ hopper = '0.111.0'; hopperd = '0.1.0' }

    # DryRun: prints keep/delete, deletes nothing, no delete call at all.
    Reset-Bucket $hopperAll $hopperLatest
    $r = Run-Prune '-Product', 'hopper', '-DryRun'
    Check 'e2e dry run: exit 0' $r.Code 0
    Check 'e2e dry run: lists the deletions' ($r.Out -match 'delete\s+hopper/hopper-0\.99\.0-win64\.zip') $true
    Check 'e2e dry run: lists the kept' ($r.Out -match 'keep\s+hopper/hopper-0\.111\.0-win64\.zip') $true
    Check 'e2e dry run: summary' ($r.Out -match 'Mirror: dry run, would prune hopper: keep 0\.111\.0, 0\.110\.2, 0\.110\.1; delete 2 files, free 20 B') $true
    Check 'e2e dry run: bucket untouched' @(Bucket-Files).Count 9
    Check 'e2e dry run: no delete call' @(Deleted-Calls).Count 0
    Check 'e2e dry run: no delete-objects at all' ((Get-Content $calls) -match '^s3api delete-objects').Count 0
    $log = Get-Content $calls | Select-Object -First 1
    Check 'e2e: R2 creds, region and checksum workarounds reach aws' ($log -match 'key=test-key-id region=auto req=when_required res=when_required endpoint=https://fake\.example\.invalid') $true

    # Real run: deletes exactly the two old releases; the other product and unknown files stay.
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e prune: exit 0' $r.Code 0
    Check 'e2e prune: summary' $r.Out 'Mirror: pruned hopper: kept 0.111.0, 0.110.2, 0.110.1; deleted 2 files, freed 20 B'
    Check 'e2e prune: bucket after' @(Bucket-Files) @('hopper/hopper-0.110.1-win64.zip', 'hopper/hopper-0.110.2-win64.zip', 'hopper/hopper-0.111.0-win64.zip',
        'hopper/latest.json', 'hopper/readme.txt', 'hopperd/hopperd-0.1.0-windows-x64.zip', 'hopperd/latest.json')
    Check 'e2e prune: deleted exactly the old ones' (Deleted-Calls | Sort-Object) @('deleted hopper/hopper-0.100.0-win64.zip', 'deleted hopper/hopper-0.99.0-win64.zip')
    # Again: nothing left to do.
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e prune again: nothing to prune' $r.Out 'Mirror: hopper has nothing to prune; kept 0.111.0, 0.110.2, 0.110.1'

    # hopperd, -Keep 2: three files per version go together.
    $serverAll = foreach ($v in '0.88.0', '0.89.0', '0.90.0') { foreach ($a in $serverAssets) { "hopperd/hopperd-$v-$a" } }
    Reset-Bucket (@($serverAll) + 'hopper/hopper-0.1.0-win64.zip') @{ hopperd = '0.90.0'; hopper = '0.1.0' }
    $r = Run-Prune '-Product', 'hopperd', '-Keep', '2'
    Check 'e2e hopperd: exit 0' $r.Code 0
    Check 'e2e hopperd: summary' ($r.Out -match '^Mirror: pruned hopperd: kept 0\.90\.0, 0\.89\.0; deleted 3 files, freed 30 B$') $true
    Check 'e2e hopperd: no 0.88.0 file left' (@(Bucket-Files) -match '0\.88\.0').Count 0
    Check 'e2e hopperd: hopper/ untouched' ('hopper/hopper-0.1.0-win64.zip' -in @(Bucket-Files)) $true

    # latest.json missing: abort with a warning, exit 3, nothing deleted (dry run or not).
    Reset-Bucket $hopperAll $null
    foreach ($extra in @(@('-DryRun'), @())) {
        $r = Run-Prune (@('-Product', 'hopper') + $extra)
        Check "e2e no latest.json ${extra}: exit 3" $r.Code 3
        Check "e2e no latest.json ${extra}: warns" ($r.Out -match 'not pruning hopper') $true
        Check "e2e no latest.json ${extra}: bucket untouched" @(Bucket-Files).Count 7
        Check "e2e no latest.json ${extra}: no delete call" ((Get-Content $calls) -match '^s3api delete-objects').Count 0
    }

    # latest.json unparsable, or naming a version that isn't among the newest N: same.
    Reset-Bucket $hopperAll @{ hopper = '0.99.0' }
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e latest outside newest N: exit 3, nothing deleted' @($r.Code, @(Bucket-Files).Count) @(3, 8)
    Reset-Bucket $hopperAll $null
    [IO.File]::WriteAllText((Join-Path $store 'bkt/hopper/latest.json'), 'garbage')
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e garbage latest.json: exit 3, nothing deleted' @($r.Code, @(Bucket-Files).Count) @(3, 8)

    # aws failing: listing fails -> error, nothing deleted; delete refused -> error exit.
    Reset-Bucket $hopperAll $hopperLatest
    $env:FAKE_AWS_FAIL = 's3api list-objects-v2'
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e listing fails: non-zero, nothing deleted' @(($r.Code -ne 0), @(Bucket-Files).Count) @($true, 9)
    $env:FAKE_AWS_FAIL = 's3 cp'
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e latest.json download fails: exit 3, nothing deleted' @($r.Code, @(Bucket-Files).Count) @(3, 9)
    $env:FAKE_AWS_FAIL = $null
    $env:FAKE_AWS_DENY_DELETE = '1'
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e delete refused: non-zero and says so' @(($r.Code -ne 0), ($r.Out -match 'refused to delete 2 objects')) @($true, $true)
    $env:FAKE_AWS_DENY_DELETE = $null

    # Missing env: fails before any aws call.
    Reset-Bucket $hopperAll $hopperLatest
    $env:R2_BUCKET = $null
    $r = Run-Prune '-Product', 'hopper'
    Check 'e2e missing R2_BUCKET: non-zero, no aws call' @(($r.Code -ne 0), (Test-Path $calls)) @($true, $false)
    $env:R2_BUCKET = 'bkt'

    # publish-mirror.ps1: -DryRun never prunes (it returns before any upload or prune), and its
    # prune call is skipped by -NoPrune, wrapped so a failure only warns.
    $publish = Get-Content -Raw (Join-Path $scripts 'publish-mirror.ps1')
    Check 'publish: has -Keep (default 3) and -NoPrune' (($publish -match '\[int\]\$Keep = 3') -and ($publish -match '\[switch\]\$NoPrune')) $true
    $i = $publish.IndexOf('if ($DryRun) {'); $j = $publish.IndexOf('prune-mirror.ps1', $i)
    Check 'publish: the dry-run return comes before the prune call' (($i -ge 0) -and ($j -gt $i) -and ($publish.IndexOf('return', $i) -lt $j)) $true
    $up = $publish.IndexOf('latest.json" --endpoint-url');
    Check 'publish: prune comes after the latest.json upload' (($up -ge 0) -and ($j -gt $up)) $true
    Check 'publish: a prune failure only warns' ($publish -match '(?s)if \(-not \$NoPrune\) \{\s*try \{.*prune-mirror\.ps1.*\} catch \{\s*Write-Warning') $true
} finally {
    foreach ($k in $oldEnv.Keys) { [Environment]::SetEnvironmentVariable($k, $oldEnv[$k]) }
    Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
}

if ($script:failures) {
    Write-Host "$script:failures of $script:checks checks failed" -ForegroundColor Red
    exit 1
}
"All $script:checks checks passed."
