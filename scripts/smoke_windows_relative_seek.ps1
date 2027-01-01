# Run the time editor from the paused transport on the fixture's private desktop.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SeekKeyboard {
    [DllImport("user32.dll")] static extern IntPtr GetKeyboardLayout(uint thread);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern short VkKeyScanEx(char letter, IntPtr layout);
    public static int Key(char letter, uint thread) {
        return VkKeyScanEx(letter, GetKeyboardLayout(thread));
    }
}
'@

function Open-TimeEntry {
    $play = Named 'Reproducir (Espacio)'
    $play.SetFocus()
    $null = Wait-Until 'focus on paused player transport' { (Named 'Reproducir (Espacio)').Current.HasKeyboardFocus }
    Invoke-Modified 17 {
        [SelectionModifier]::ModifierEvent($windowHandle, 0x47, $true)
        try { $null = Wait-Until 'Ctrl+G opened the time editor' { (Seek-Field).Current.HasKeyboardFocus } }
        finally { [SelectionModifier]::ModifierEvent($windowHandle, 0x47, $false) }
    }
}

function Enter-Offset([string]$text) {
    $owner = 0
    $thread = [SmokeWindow]::GetWindowThreadProcessId($windowHandle, [ref]$owner)
    if ($owner -ne $app.Id) { throw 'Unexpected player window owner' }
    $prefix = ''
    foreach ($letter in $text.ToCharArray()) {
        $mapped = [SeekKeyboard]::Key($letter, $thread)
        if ($mapped -lt 0 -or ($mapped -shr 8) -gt 1) { throw "The test keyboard cannot type '$letter' with a plain or shifted key" }
        $characterKey = $mapped -band 0xff
        $expected = $prefix + $letter
        $null = Wait-Until "type '$expected' in the time editor" {
            $field = Seek-Field
            if (-not $field) { throw 'Time editor closed while typing' }
            $value = Seek-FieldValue
            if ($value -ceq $expected) { return $true }
            if ($value -cne $prefix) { throw "Expected '$prefix' before the next key, found '$value'" }
            if (-not $field.Current.HasKeyboardFocus) { $field.SetFocus(); return $false }
            if ($mapped -band 0x100) { Invoke-Modified 16 { Send-Key $characterKey } } else { Send-Key $characterKey }
            (Seek-FieldValue) -ceq $expected
        }
        $prefix = $expected
    }
}

function Range-Millis {
    $node = Named 'Posición de reproducción'
    $node.GetCurrentPattern([Windows.Automation.RangeValuePattern]::Pattern).Current.Value
}

function Test-RelativeSeek {
    Invoke-Button 'Pausar (Espacio)'
    $null = Wait-Until 'opening has paused' { Named 'Reproducir (Espacio)' }
    Seek-Timeline 48
    $null = Wait-Until 'paused blue frame at 0:48' { (Playback-Time) -eq 48 -and (Frame-Colour) -eq 'blue' }
    $marker = Confirm-PausedBlueScene -Save
    $sourceMillis = Range-Millis
    $savedScene = Get-ChildItem -LiteralPath (Join-Path $Work 'profile/session') -Filter '*.scenes.json' -File
    $savedMillis = (Get-Content -Raw -LiteralPath $savedScene.FullName | ConvertFrom-Json).'0'[0].at_ms
    Open-TimeEntry
    Enter-Offset '-1:00'
    $null = Wait-Until 'the time editor explains the lower bound' {
        -not (Named 'Saltar').Current.IsEnabled -and (Named 'El destino queda antes del inicio.') -and (Named 'Duración · 1:12')
    }
    Send-Key 13
    $null = Wait-Until 'invalid offset leaves the editor open' { (Seek-FieldValue) -ceq '-1:00' }
    Invoke-Button 'Cancelar'
    $null = Wait-Until 'cancel returns focus to paused transport' { (Named 'Reproducir (Espacio)').Current.HasKeyboardFocus }
    Open-TimeEntry
    Enter-Offset '-0:16'
    $null = Wait-Until 'relative offset resolves against 0:48' { (Named 'Destino · 0:32') -and (Named 'Saltar').Current.IsEnabled }
    if ($CaptureFrames) {
        $image = Get-WindowBitmap
        try { $image.Save((Join-Path $Work 'waiting.png'), [Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
    Send-Key 13
    $null = Wait-Until 'Enter applied relative seek and kept the confirmed return position' {
        (Playback-Time) -eq 32 -and (Named 'Volver a 0:48').Current.IsEnabled -and (Named 'Salto a 0:32')
    }
    $requested = Playback-Time
    $duringWait = Wait-Until 'the held video frame remains visible behind the missing-data notice' { Green-FrameMarker }
    if ([Math]::Abs($duringWait - $marker) -gt 2) { throw "Missing seek replaced the paused picture ($marker to $duringWait)" }
    Invoke-Button 'Volver a 0:48'
    $null = Wait-Until 'relative seek returns to the original paused picture' {
        (Playback-Time) -eq 48 -and (Frame-Colour) -eq 'blue' -and (Named 'Reproducir (Espacio)') -and -not (Return-Button)
    }
    $restored = Confirm-PausedBlueScene
    $returnedMillis = Range-Millis
    if ($sourceMillis -ne $savedMillis -or $returnedMillis -ne $savedMillis -or [Math]::Abs($restored - $marker) -gt 2) {
        throw "Return mismatch: markers before/during/after seek $marker/$duringWait/$restored; range $sourceMillis to $returnedMillis ms, saved bookmark $savedMillis ms"
    }
    # Observe at least four frame periods of the eight-fps source after the decoder has settled.
    $held = [Diagnostics.Stopwatch]::StartNew()
    do {
        $sample = Green-FrameMarker
        if ($null -eq $sample -or [Math]::Abs($sample - $restored) -gt 2) {
            throw "The paused picture changed after returning ($restored to $sample px at $($held.ElapsedMilliseconds) ms)"
        }
        Start-Sleep -Milliseconds 40
    } while ($held.ElapsedMilliseconds -lt 500)
    return @{
        requested=$requested; returned=(Playback-Time); savedMs=$savedMillis
        sourceMarker=$marker; heldMarker=$duringWait; returnedMarker=$restored
    }
}
