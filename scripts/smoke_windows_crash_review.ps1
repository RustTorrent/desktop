# Run only through smoke_windows_crash_review.py on its private desktop.
param([string]$Application, [string]$Work, [ValidateSet('Escape','Cancel')][string]$Dismissal)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'smoke_windows_ui.ps1')
$profileDir = Join-Path $Work 'profile'
$marker = Join-Path $profileDir 'diagnostics\session.active'
$running = [Diagnostics.FileVersionInfo]::GetVersionInfo($Application).ProductVersion
$caption = 'RustTorrent ' + [char]0xb7 + ' v' + $running
$heading = 'RustTorrent se cerró de forma inesperada'
$privacy = 'El envío es opcional. No incluye nombres de archivos, rutas, direcciones de pares ni registros. Conservamos el informe hasta 30 días.'
$fields = [ordered]@{
    'Versión afectada' = '0.212.0'
    'Sistema' = 'Windows x64'
    'Tipo de fallo' = 'Fallo interno de Rust'
    'Componente' = 'Motor de transferencias'
    'Tiempo en uso' = 'De 1 a 10 minutos'
    'Código del fallo' = '5badce005badce00'
}
$frames = [ordered]@{}
$app = $null
$windowHandle = [IntPtr]::Zero

function Open-Manager {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Application
    $start.WorkingDirectory = Split-Path -LiteralPath $Application
    $start.UseShellExecute = $false
    foreach ($name in @($start.EnvironmentVariables.Keys)) {
        if ($name -like 'RUSTTORRENT_*') { $start.EnvironmentVariables.Remove($name) }
    }
    $start.EnvironmentVariables['RUSTTORRENT_DATA_DIR'] = $profileDir
    $start.EnvironmentVariables['RUSTTORRENT_DISABLE_USAGE'] = '1'
    $start.EnvironmentVariables['RUSTTORRENT_QA'] = '1'
    $script:app = [Diagnostics.Process]::Start($start)
    $script:windowHandle = Wait-Until 'library caption with running product version' {
        $handle = [SmokeWindow]::FindTitle($app.Id, $caption)
        if ($handle -ne [IntPtr]::Zero) { $handle }
    } 35
}

function Assert-Library {
    $null = Wait-Until 'unobstructed manager without a report' {
        (Named 'Ajustes' -Actionable) -and (Named 'Abrir torrent' -Actionable) -and
            -not (Named $heading) -and -not (Named 'Enviar informe' -Actionable)
    } 25
    if (-not (Test-Path -LiteralPath $marker -PathType Leaf)) { throw 'Missing private diagnostic session' }
    if ((Named 'Informe enviado') -or (Named 'Enviando el informe…') -or (Named 'Reintentar envío')) {
        throw 'Unexpected delivery state'
    }
}

function Close-Manager {
    if (-not [SmokeWindow]::PostMessage($windowHandle, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) -or
        -not $app.WaitForExit(15000) -or $app.ExitCode -ne 0) { throw 'The manager did not exit cleanly' }
    $app.Dispose()
    $script:app = $null
    $script:windowHandle = [IntPtr]::Zero
    if (Test-Path -LiteralPath $marker) { throw 'A clean exit retained a session marker' }
}

function Save-Frame([string]$name) {
    $frame = Get-WindowBitmap -IncludeCaption
    try { $frame.Save((Join-Path $Work "$name.png"), [Drawing.Imaging.ImageFormat]::Png) }
    finally { $frame.Dispose() }
}

function Inspect-Review([int]$width, [int]$height) {
    $outer = [SmokeWindow+Rect]::new()
    $client = [SmokeWindow+Rect]::new()
    if (-not [SmokeWindow]::GetWindowRect($windowHandle, [ref]$outer) -or
        -not [SmokeWindow]::GetClientRect($windowHandle, [ref]$client)) { throw 'Missing manager window' }
    $w = $width + $outer.Right - $outer.Left - $client.Right
    $h = $height + $outer.Bottom - $outer.Top - $client.Bottom
    if (-not [SmokeWindow]::MoveWindow($windowHandle, 32, 30, $w, $h, $true)) { throw 'Cannot resize manager' }
    $null = Wait-Until "$width x $height review" {
        [SmokeWindow]::GetClientRect($windowHandle, [ref]$client) -and
            $client.Right -eq $width -and $client.Bottom -eq $height -and
            (Named $heading) -and (Named 'Cancelar' -Actionable) -and (Named 'Enviar informe' -Actionable)
    }
    Start-Sleep -Milliseconds 400
    $size = "$($width)x$height"
    Save-Frame "review-$size"
    $origin = [SmokeWindow+Point]::new()
    if (-not [SmokeWindow]::ClientToScreen($windowHandle, [ref]$origin)) { throw 'Missing client origin' }
    $bounds = @{}
    foreach ($node in (Controls)) {
        $name = Label $node
        if ($name) { $bounds[$name] = $node.Current.BoundingRectangle }
    }
    $references = @($bounds.Keys | Where-Object { $_ -cmatch '^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$' })
    if ($references.Count -ne 1) { throw "Missing or ambiguous report reference at $size" }
    $required = @($heading, 'Cerrar diálogo', 'Referencia', 'Copiar referencia', $references[0], $privacy, 'Cancelar', 'Enviar informe')
    foreach ($name in ($required + @($fields.Keys) + @($fields.Values))) {
        $box = $bounds[$name]
        if (-not $box -or $box.IsEmpty -or $box.Width -le 0 -or $box.Height -le 0 -or
            $box.Left -lt $origin.X -or $box.Top -lt $origin.Y -or
            $box.Right -gt $origin.X + $width + 1 -or $box.Bottom -gt $origin.Y + $height + 1) {
            throw "Missing or clipped review field '$name' at $size"
        }
    }
    $bottom = $bounds[$heading].Bottom
    foreach ($name in $fields.Keys) {
        $key = $bounds[$name]
        $value = $bounds[$fields[$name]]
        if ($key.Top -lt $bottom - 1 -or $key.Right -ge $value.Left -or [Math]::Abs($key.Top - $value.Top) -gt 1) {
            throw "Misaligned diagnostic row '$name' at $size"
        }
        $bottom = [Math]::Max($key.Bottom, $value.Bottom)
    }
    $cancel = $bounds['Cancelar']
    $send = $bounds['Enviar informe']
    if ($bottom -ge $bounds['Referencia'].Top -or $bounds[$privacy].Bottom -ge $cancel.Top -or
        [Math]::Abs($cancel.Top - $send.Top) -gt 1 -or [Math]::Abs($cancel.Height - $send.Height) -gt 1 -or
        $cancel.Height -lt 31 -or $cancel.Right -ge $send.Left) { throw "Invalid review footer at $size" }
    $frames[$size] = @{titleTop=$bounds[$heading].Top - $origin.Y; lastRowBottom=$bottom - $origin.Y;
        footerTop=$cancel.Top - $origin.Y; footerBottom=$cancel.Bottom - $origin.Y}
    return $references[0]
}

$result = 1
try {
    if (-not [IO.Path]::IsPathRooted($profileDir) -or (Split-Path -Leaf $Work) -notlike 'rusttorrent-crash-review-*' -or
        -not (Test-Path -LiteralPath (Join-Path $profileDir 'native-updates.json'))) { throw 'Missing isolated profile' }
    Open-Manager
    Assert-Library
    Close-Manager

    # Simulate only the marker a prior process would have left on disk.
    $started = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - 94
    $lines = 'panic_report', "rt1 0.212.0 $started", 'engine 5badce005badce00', ''
    $bytes = [Text.Encoding]::ASCII.GetBytes($lines -join [char]10)
    $file = [IO.File]::Open($marker, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try { $file.Write($bytes, 0, $bytes.Length) } finally { $file.Dispose() }
    Open-Manager
    $null = Wait-Until 'synthetic crash review' { Named $heading } 25
    if ($Dismissal -eq 'Escape') {
        $first = Inspect-Review 1120 720
        $second = Inspect-Review 680 470
    } else {
        $first = Inspect-Review 680 470
        $second = Inspect-Review 1120 720
    }
    if ($first -cne $second) { throw 'The report reference changed during resize' }

    # Never use coordinates or a default action. Only Escape and the named Cancel are allowed.
    if ($Dismissal -eq 'Escape') { [TrackerText]::Press($windowHandle, 27) }
    else { Invoke-Button 'Cancelar' }
    Assert-Library
    Close-Manager
    Open-Manager
    Assert-Library
    Close-Manager
    @{version=$running; dismissal=$Dismissal; frames=$frames} | ConvertTo-Json -Depth 4 |
        Set-Content -Encoding UTF8 -LiteralPath (Join-Path $Work 'bounds.json')
    $result = 0
} catch {
    $details = ($_ | Out-String) + $_.ScriptStackTrace
    if ($app -and -not $app.HasExited -and $windowHandle -ne [IntPtr]::Zero) {
        try { Save-Frame 'error' } catch {}
    }
    [IO.File]::WriteAllText((Join-Path $Work 'error.txt'), $details)
} finally {
    if ($app -and -not $app.HasExited) { $app.Kill(); $app.WaitForExit() }
}
exit $result
