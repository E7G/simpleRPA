param(
    [Parameter(Mandatory = $true)]
    [string] $PackagePath
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$package = (Resolve-Path -LiteralPath $PackagePath).Path
$e = Join-Path $package 'simplerpa.exe'
$cfg = Join-Path $package 'config/local.json'
$hash = (Get-FileHash -LiteralPath $cfg).Hash
$state = Join-Path $package 'state'
if (Test-Path -LiteralPath $state) { throw 'Expected a clean portable package' }
foreach ($doc in @('DIAGNOSTICS.md', 'DAILY_QUEUE.md')) {
    if (-not (Test-Path -LiteralPath (Join-Path $package $doc) -PathType Leaf)) {
        throw "Missing package guide: $doc"
    }
}
$p = & $e --config $cfg session preflight | ConvertFrom-Json
if ($p.platform -ne 'windows' -or $p.configured -ne $true -or $p.helper_ready -ne $true -or
    -not $p.reason_code -or -not $p.state -or $p.state -eq 'ready' -or
    $p.agent_ready -ne $false -or $p.controller_live -ne $false -or
    $p.queued_count -ne 0 -or $p.in_flight_count -ne 0 -or
    (Test-Path -LiteralPath $state) -or $hash -ne (Get-FileHash -LiteralPath $cfg).Hash) {
    throw 'Fresh preflight must report no live worker and must not initialize the queue'
}
Write-Output 'Packaged child-session preflight is read-only and does not need a controller or a device.'
