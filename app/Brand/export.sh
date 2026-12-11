#!/bin/sh
# Render Mac previews and web icons from the editable artwork.
set -eu
cd "$(dirname "$0")"

ictool="$(xcode-select -p)/../Applications/Icon Composer.app/Contents/Executables/ictool"
mkdir -p previews
for size in 128 256 512; do
    "$ictool" AppIcon.icon --export-image --platform macOS --rendition Default \
        --width "$size" --height "$size" --scale 1 --output-file "previews/icon-$size.png"
done

rsvg-convert -w 32 -h 32 mark.svg -o favicon-32.png
rsvg-convert -w 180 -h 180 touch.svg -o favicon-180.png
