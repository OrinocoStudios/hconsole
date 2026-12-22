#!/bin/sh
# assets/logo.jpg -> assets/HConsole.icns and the web's images.
# Needs ImageMagick. Run it only when the logo changes.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

# The tile without its white backdrop, in macOS's shape: 824 of 1024, r=190.
tile() { # <crop> <out>
  magick assets/logo.jpg -crop "$1" +repage -resize 824x824! \
    \( -size 824x824 xc:black -fill white -draw 'roundrectangle 0,0 823,823 190,190' \) \
    -alpha off -compose CopyOpacity -composite \
    -compose Over -background none -gravity center -extent 1024x1024 PNG32:"$2"
}
tile 1462x1518+235+207 "$tmp/full.png"
# At 64 px and below the wordmark is noise: only the hydra.
tile 1212x1212+362+262 "$tmp/small.png"

set_=$tmp/HConsole.iconset; mkdir "$set_"
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    px=$((size * scale)); from=full; [ "$px" -le 64 ] && from=small
    name=icon_${size}x${size}; [ "$scale" = 2 ] && name=$name@2x
    magick "$tmp/$from.png" -resize ${px}x${px} PNG32:"$set_/$name.png"
  done
done
iconutil -c icns "$set_" -o assets/HConsole.icns

mkdir -p web/img
magick "$tmp/full.png" -trim +repage -resize 1000x1000 -quality 88 web/img/hconsole.webp
magick "$tmp/small.png" -trim +repage -resize 180x180 web/img/favicon.png
