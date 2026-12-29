#!/usr/bin/env bash
# Linux ve macOS paketi (deneysel). Once derle: cargo build --release
# Sonra: ./package.sh v0.1.1    Sonuc: target/altf10-<surum>-<sistem>-experimental.*
# Linux'ta GStreamer dagitimin kendi paketlerinden gelir. macOS'ta resmi GStreamer.framework'ten kopyalanip .app icine konur.
set -euo pipefail
version=${1:?surum eksik, ornek: v0.1.1}
cd "$(dirname "$0")"
work=target/package
if [ -e "$work" ]; then echo "$work zaten var, once sil" >&2; exit 1; fi
mkdir -p "$work"
cargo run --release --locked --example icon -- "$work/altf10.png"

if [ "$(uname)" = Linux ]; then
    name="altf10-$version-linux-x64-experimental"
    mkdir "$work/$name"
    cp target/release/altf10 README.md README.tr.md "$work/altf10.png" "$work/$name/"
    tar -czf "target/$name.tar.gz" -C "$work" "$name"
    exit
fi

name="altf10-$version-macos-arm64-experimental"
gst=/Library/Frameworks/GStreamer.framework/Versions/1.0
app="$work/altf10.app/Contents"
# Kitapliklar Resources icinde: GStreamer eklentilerini kendi kitapliginin yanindaki gstreamer-1.0 klasorunde arar,
# codesign ise adinda nokta olan klasoru Frameworks altinda kabul etmez.
lib="$app/Resources/lib"
mkdir -p "$app/MacOS" "$lib/gstreamer-1.0" "$app/Resources/libexec/gstreamer-1.0"

take() { lipo "$1" -thin arm64 -output "$2" 2>/dev/null || cp -L "$1" "$2"; }
needs() {
    local dep
    for dep in $(otool -L "$1" | awk 'NR > 1 && $1 ~ /^@rpath\// { sub("@rpath/", "", $1); print $1 }'); do
        if [ ! -e "$lib/$dep" ] && [ -e "$gst/lib/$dep" ]; then
            take "$gst/lib/$dep" "$lib/$dep"
            needs "$lib/$dep"
        fi
    done
}

cp target/release/altf10 "$app/MacOS/altf10"
install_name_tool -delete_rpath "$gst/lib" -add_rpath @executable_path/../Resources/lib "$app/MacOS/altf10"
needs "$app/MacOS/altf10"
# Yeni bir GStreamer elemani kullanilirsa eklentisi buraya eklenmeli. GPL olanlar (x264 gibi) konmaz.
for p in app applemedia audioconvert audiomixer audioparsers audiorate audioresample autodetect coreelements debug \
    isomp4 libav matroska opus opusparse osxaudio playback typefindfunctions videoconvertscale videoparsersbad videorate volume; do
    take "$gst/lib/gstreamer-1.0/libgst$p.dylib" "$lib/gstreamer-1.0/libgst$p.dylib"
    needs "$lib/gstreamer-1.0/libgst$p.dylib"
done
scanner="$app/Resources/libexec/gstreamer-1.0/gst-plugin-scanner"
take "$gst/libexec/gstreamer-1.0/gst-plugin-scanner" "$scanner"
needs "$scanner"
install_name_tool -add_rpath @executable_path/../../lib "$scanner" 2>/dev/null || true
if [ -d "$gst/share/licenses" ]; then cp -R "$gst/share/licenses" "$app/Resources/licenses"; fi

mkdir "$work/altf10.iconset"
for s in 16 32 128 256 512; do
    sips -z $s $s "$work/altf10.png" --out "$work/altf10.iconset/icon_${s}x$s.png" > /dev/null
    sips -z $((s * 2)) $((s * 2)) "$work/altf10.png" --out "$work/altf10.iconset/icon_${s}x$s@2x.png" > /dev/null
done
iconutil -c icns "$work/altf10.iconset" -o "$app/Resources/altf10.icns"

cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>altf10</string>
<key>CFBundleIconFile</key><string>altf10</string>
<key>CFBundleIdentifier</key><string>io.github.omersrnone.altf10</string>
<key>CFBundleName</key><string>altf10</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>${version#v}</string>
<key>CFBundleVersion</key><string>${version#v}</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSMicrophoneUsageDescription</key><string>altf10 records your microphones as separate tracks of a clip.</string>
</dict></plist>
PLIST

# Apple hesabi olmadan yalnizca yerel imza: arm64 imzasiz programi hic acmaz.
find "$app/Resources" -type f \( -name '*.dylib' -o -name gst-plugin-scanner \) -exec codesign --force --sign - {} +
codesign --force --sign - "$work/altf10.app"
codesign --verify --strict "$work/altf10.app"
ditto -c -k --keepParent "$work/altf10.app" "target/$name.zip"
