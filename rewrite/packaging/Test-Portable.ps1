param(
    [Parameter(Mandatory = $true)]
    [string] $PackagePath
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$package = (Resolve-Path -LiteralPath $PackagePath).Path
$engine = Join-Path $package 'simplerpa.exe'

foreach ($file in @('Start-simpleRPA.cmd', 'run.bat', 'simplerpa.exe', 'simplerpa_console.exe',
        'flutter_windows.dll', 'file_selector_windows_plugin.dll', 'data/app.so',
        'config/local.json', 'child-session/simplerpa-child-session.exe', 'main.py', 'app_launcher.py')) {
    if (-not (Test-Path -LiteralPath (Join-Path $package $file) -PathType Leaf)) {
        throw "Missing portable file: $file"
    }
}

if ((Get-FileHash -LiteralPath (Join-Path $package 'Start-simpleRPA.cmd')).Hash -ne
    (Get-FileHash -LiteralPath (Join-Path $package 'run.bat')).Hash) {
    throw 'Portable aliases must be identical and use no Python/Pixi'
}
Push-Location $package
try {
    foreach ($alias in @('.\Start-simpleRPA.cmd', '.\run.bat')) {
        $checked = & $alias '--check-launch'
        if ($LASTEXITCODE -ne 0 -or "$checked" -notmatch 'not started') {
            throw "Launcher preflight failed: $alias"
        }
    }
}
finally { Pop-Location }
$pythonEntry = Join-Path $package 'main.py'
$launch = python -B $pythonEntry --rewrite --check-launch | ConvertFrom-Json
if ($launch.started -ne $false -or $launch.mode -ne 'rewrite' -or $launch.engine -ne $engine -or
    (Test-Path -LiteralPath (Join-Path $package 'crash.log'))) {
    throw 'Optional Python entry did not resolve to the same portable executable'
}

$directory = Join-Path ([System.IO.Path]::GetTempPath()) ('simpleRPA import ' + [Guid]::NewGuid().ToString('N'))
New-Item -Path $directory -ItemType Directory | Out-Null
try {
    $config = Join-Path $directory 'compat.json'
    $database = Join-Path $directory 'compat.sqlite'
    $actions = Join-Path $directory 'step.rpa.json'
    $queue = Join-Path $directory 'smoke.scripts.json'
    $registry = Join-Path $directory 'launch_commands.json'
    $helper = Join-Path $package 'child-session/simplerpa-child-session.exe'
    @{ database = 'compat.sqlite'; jobs = @(); unknown_user_setting = 'preserve';
       child_session = @{ helper = $helper; auto_connect = $false } } |
        ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $config -Encoding utf8NoBOM
    '{"actions":[{"action_type":"mouse_click_relative","params":{"x":12,"y":18},"window_title":"Synthetic window"}]}' |
        Set-Content -LiteralPath $actions -Encoding utf8NoBOM
    '{"scripts":[{"path":"./step.rpa.json","name":"Synthetic step"}],"speed":1,"repeat":1,"window":{"title":"Synthetic window"},"launch_command_id":"smoke"}' |
        Set-Content -LiteralPath $queue -Encoding utf8NoBOM
    $missingExe = Join-Path $directory 'missing.exe'
    @{ commands = @{ smoke = @{ id = 'smoke'; name = 'Synthetic old command'; command = ('"{0}" --once' -f $missingExe); delay_after_launch = 0.5 } } } |
        ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $registry -Encoding utf8NoBOM
    $configHash = (Get-FileHash -LiteralPath $config).Hash
    $listed = & $engine --config $config legacy-commands $registry | ConvertFrom-Json
    if ($listed.commands.Count -ne 1 -or $listed.commands[0].id -ne 'smoke' -or $listed.commands[0].state -ne 'stale') {
        throw 'Old command registry was not recognized read-only'
    }
    $plan = @('--id', 'compat-smoke', '--title', 'Synthetic window', '--legacy-command-file', $registry, '--skip-launch')
    $preview = & $engine --config $config import-legacy $queue @plan | ConvertFrom-Json
    if (-not $preview.ready -or $preview.applied -or $preview.location -ne 'child_session' -or
        $preview.launch.state -ne 'skipped' -or -not $preview.revision -or
        $configHash -ne (Get-FileHash -LiteralPath $config).Hash -or (Test-Path -LiteralPath $database)) {
        throw 'Packaged preview did not stay read-only'
    }
    Add-Content -LiteralPath $config -Value '' -Encoding utf8NoBOM
    $afterEdit = (Get-FileHash -LiteralPath $config).Hash
    if ($afterEdit -eq $configHash) { throw 'Smoke config revision was not changed' }
    $rejected = & $engine --config $config import-legacy $queue @plan --apply --expected-revision $preview.revision | ConvertFrom-Json
    if ($rejected.applied -or $afterEdit -ne (Get-FileHash -LiteralPath $config).Hash -or (Test-Path -LiteralPath $database)) {
        throw 'Stale preview unexpectedly wrote configuration'
    }
    $fresh = & $engine --config $config import-legacy $queue @plan | ConvertFrom-Json
    if (-not $fresh.ready -or $fresh.revision -eq $preview.revision) { throw 'Fresh configuration revision missing' }
    $applied = & $engine --config $config import-legacy $queue @plan --apply --expected-revision $fresh.revision | ConvertFrom-Json
    $written = Get-Content -LiteralPath $config -Raw | ConvertFrom-Json
    if (-not $applied.applied -or $written.jobs.Count -ne 1 -or $written.jobs[0].id -ne 'compat-smoke' -or
        $null -ne $written.jobs[0].schedule -or $written.unknown_user_setting -ne 'preserve' -or
        (Test-Path -LiteralPath $database)) {
        throw 'Packaged import did not preserve isolated/manual configuration'
    }
    & $engine --config $config verify compat-smoke | Out-Null
    $trace = & $engine --config $config rehearse compat-smoke | ConvertFrom-Json
    if ($trace.input_sent -ne $false -or $trace.trace.clicks.Count -ne 1 -or
        $trace.trace.clicks[0].x -ne 12 -or $trace.trace.clicks[0].y -ne 18 -or (Test-Path -LiteralPath $database)) {
        throw 'Imported synthetic action could not rehearse without device input'
    }
    & $engine --config $config schedule compat-smoke --time '07:15' --timezone 'Asia/Shanghai' | Out-Null
    $status = & $engine --config $config status | ConvertFrom-Json
    if ($status.jobs[0].schedule.time -notmatch '^07:15(?::00)?$' -or
        $status.jobs[0].schedule.timezone -ne 'Asia/Shanghai' -or $status.runs.Count -ne 0 -or
        -not (Test-Path -LiteralPath $database -PathType Leaf)) {
        throw 'Daily schedule was not persisted separately from manual enqueue'
    }
    & $engine --config $config enqueue compat-smoke --require-location child-session | Out-Null
    $enqueued = & $engine --config $config status | ConvertFrom-Json
    if ($enqueued.runs.Count -ne 1 -or $enqueued.runs[0].state -ne 'queued' -or
        $enqueued.runs[0].location -ne 'child_session') {
        throw 'Manual enqueue did not target the child-session queue'
    }
    & $engine --config $config schedule compat-smoke --off | Out-Null
    $disabled = & $engine --config $config status | ConvertFrom-Json
    if ($null -ne $disabled.jobs[0].schedule) {
        throw 'Disabling the persisted schedule failed'
    }
    Write-Output 'Portable launchers, read-only import preview, revision-bound save, rehearsal, schedule and isolated queue OK; no device or worker was started.'
}
finally {
    Remove-Item -LiteralPath $directory -Recurse -Force -ErrorAction SilentlyContinue
}
