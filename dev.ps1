# GStreamer'i bulup cargo'yu onunla calistirir. Ornek: .\dev.ps1 run --release
$keys = 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
$gst = Get-ItemProperty $keys -ErrorAction SilentlyContinue |
    Where-Object { $_.DisplayName -like 'GStreamer 1.0 (MSVC*' } |
    Select-Object -First 1 -ExpandProperty InstallLocation
if (-not $gst) { throw 'GStreamer 1.0 (MSVC) kurulu degil: winget install gstreamerproject.gstreamer' }
$env:PATH = "$gst\bin;$env:PATH"
$env:PKG_CONFIG_PATH = "$gst\lib\pkgconfig"
# Pano kasasinin sifrelemesi (SQLCipher) GStreamer ile gelen OpenSSL kitapligini kullanir; orada adi crypto.lib.
$ssl = "$PSScriptRoot\target\openssl"
if (-not (Test-Path "$ssl\libcrypto.lib")) {
    New-Item -ItemType Directory -Force $ssl | Out-Null
    Copy-Item "$gst\lib\crypto.lib" "$ssl\libcrypto.lib"
}
$env:OPENSSL_LIB_DIR = $ssl
$env:OPENSSL_INCLUDE_DIR = "$gst\include"
cargo @args
exit $LASTEXITCODE
