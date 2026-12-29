# Dagitilacak Windows paketi: program, kullandigi GStreamer eklentileri ve onlarin gerektirdigi DLL'ler.
# Once derle: .\dev.ps1 build --release    Sonra: .\package.ps1 v0.1.0    Sonuc: target\altf10-v0.1.0-windows-x64.zip
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
# Yeni bir GStreamer elemani kullanilirsa eklentisi buraya eklenmeli. GPL olanlar (x264 gibi) konmaz.
$plugins = 'amfcodec app audioconvert audiomixer audioparsers audiorate audioresample autodetect coreelements d3d11 debug isomp4 libav matroska mediafoundation nvcodec opus opusparse playback qsv typefindfunctions videoconvertscale videoparsersbad videorate volume wasapi2' -split ' '
$keys = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
$gst = Get-ItemProperty $keys -ErrorAction SilentlyContinue |
    Where-Object { $_.DisplayName -like 'GStreamer 1.0 (MSVC*' } |
    Select-Object -First 1 -ExpandProperty InstallLocation
if (-not $gst) { throw 'GStreamer 1.0 (MSVC) kurulu degil' }
$dumpbin = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -Last 1
if (-not $dumpbin) { throw 'dumpbin yok' }

$name = "altf10-$Version-windows-x64"
$out = "$PSScriptRoot\target\$name"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
$null = New-Item -ItemType Directory "$out\lib\gstreamer-1.0", "$out\libexec\gstreamer-1.0"
Copy-Item "$PSScriptRoot\target\release\altf10.exe", "$PSScriptRoot\README.md", "$PSScriptRoot\README.tr.md" $out
Copy-Item "$gst\share\licenses" "$out\licenses" -Recurse
$todo = [Collections.Generic.Queue[string]]::new()
$todo.Enqueue("$out\altf10.exe")
foreach ($p in $plugins) {
    Copy-Item "$gst\lib\gstreamer-1.0\gst$p.dll" "$out\lib\gstreamer-1.0"
    $todo.Enqueue("$out\lib\gstreamer-1.0\gst$p.dll")
}
Copy-Item "$gst\libexec\gstreamer-1.0\gst-plugin-scanner.exe" "$out\libexec\gstreamer-1.0"
$todo.Enqueue("$out\libexec\gstreamer-1.0\gst-plugin-scanner.exe")
while ($todo.Count) {
    foreach ($line in & $dumpbin /nologo /dependents $todo.Dequeue()) {
        $dll = $line.Trim()
        if ($dll -match '^\S+\.dll$' -and (Test-Path "$gst\bin\$dll") -and -not (Test-Path "$out\$dll")) {
            Copy-Item "$gst\bin\$dll" $out
            $todo.Enqueue("$out\$dll")
        }
    }
}
# Visual C++ calisma kitapligi kurulu olmayan bilgisayarlar icin.
$crt = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -find "VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" | Select-Object -Last 1
if (-not $crt) { throw "Visual C++ calisma kitapligi yok" }
Copy-Item "$crt\vcruntime140.dll", "$crt\vcruntime140_1.dll", "$crt\msvcp140.dll" $out
Compress-Archive $out "$PSScriptRoot\target\$name.zip" -Force
'{0}: {1:n0} MB' -f "$name.zip", ((Get-Item "$PSScriptRoot\target\$name.zip").Length / 1MB)
