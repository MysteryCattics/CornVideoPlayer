#!/usr/bin/env bash
set -euo pipefail

prefix=${MINGW_PREFIX:?Run under an MSYS2 MinGW environment or set MINGW_PREFIX to the Windows sysroot}
build=${1:-target/release}
bundle=${2:-dist/CornVideo-Windows-x64}
objdump=${OBJDUMP:-objdump}
mkdir -p "$bundle/bin" "$bundle/lib" "$bundle/share"

cp "$build/corn-player.exe" "$build/cvp.exe" "$prefix/bin/ffmpeg.exe" "$prefix/bin/ffprobe.exe" "$bundle/bin/"
mkdir -p "$bundle/lib/gstreamer-1.0" "$bundle/libexec/gstreamer-1.0"
cp "$prefix/lib/gstreamer-1.0/"*.dll "$bundle/lib/gstreamer-1.0/"
cp "$prefix/libexec/gstreamer-1.0/gst-plugin-scanner.exe" "$bundle/libexec/gstreamer-1.0/"
if [[ -d "$prefix/lib/gtk-4.0" ]]; then cp -R "$prefix/lib/gtk-4.0" "$bundle/lib/"; fi
if [[ -d "$prefix/lib/gdk-pixbuf-2.0" ]]; then cp -R "$prefix/lib/gdk-pixbuf-2.0" "$bundle/lib/"; fi
for directory in glib-2.0 icons licenses; do
    if [[ -d "$prefix/share/$directory" ]]; then
        cp -R "$prefix/share/$directory" "$bundle/share/"
    fi
done
icons="$bundle/share/icons/hicolor/512x512/apps"
mkdir -p "$icons"
cp src/player/Logo.png "$icons/io.github.MysteryCattics.CornVideoPlayer.png"

# Copy the transitive PE imports of the executables and loadable modules.
shopt -s nocasematch
declare -A libraries=()
for source in "$prefix/bin/"*.dll; do
    filename=${source##*/}
    libraries["${filename,,}"]="$source"
done
mapfile -d '' queue < <(find "$bundle/bin" "$bundle/lib" "$bundle/libexec" -type f \( -iname '*.dll' -o -iname '*.exe' \) -print0)
for ((i = 0; i < ${#queue[@]}; i++)); do
    while IFS= read -r dll; do
        source=${libraries["${dll,,}"]:-}
        if [[ -n "$source" && ! -f "$bundle/bin/${source##*/}" ]]; then
            cp "$source" "$bundle/bin/"
            queue+=("$bundle/bin/${source##*/}")
        fi
    done < <("$objdump" -p "${queue[i]}" | sed -n 's/^[[:space:]]*DLL Name: //p' | tr -d '\r')
done

cp packaging/windows/README.txt "$bundle/"
