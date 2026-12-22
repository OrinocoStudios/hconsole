#!/bin/sh
# Builds dist/HConsole.app and dist/HConsole-<version>-<arch>.dmg.
#
# The app carries the ACP adapters and a Node to run them, not the agents'
# CLIs: it uses the claude and codex the user installed and signed in to.
#
# SIGN_IDENTITY: a "Developer ID Application" certificate. Without it the app
# is signed ad hoc and other Macs ask before opening it.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)
arch=$(uname -m)
app=$root/dist/HConsole.app
res=$app/Contents/Resources
identity=${SIGN_IDENTITY:--}

cargo build --release -p app -p remote

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$res/adapters/bin"
cp target/release/orinoco-term "$app/Contents/MacOS/hconsole"
cp target/release/orinoco-remote "$app/Contents/MacOS/"
cp assets/HConsole.icns "$res/"

# The adapters, minus the 650 MB of agents npm brings along.
cp adapters/package.json adapters/package-lock.json "$res/adapters/"
npm ci --prefix "$res/adapters" --omit=dev --ignore-scripts --no-fund --no-audit
rm -rf "$res"/adapters/node_modules/@openai/codex* \
  "$res"/adapters/node_modules/@anthropic-ai/claude-agent-sdk-* \
  "$res"/adapters/node_modules/.bin

node=$(node -p process.execPath)
# Homebrew's links to libraries other Macs do not have.
if otool -L "$node" | tail -n +2 | grep -vqE '^[[:space:]]+(/usr/lib|/System)/'; then
  echo "package-mac: $node needs libraries outside macOS; use nodejs.org's" >&2
  exit 1
fi
cp "$node" "$res/adapters/node"
chmod 755 "$res/adapters/node"

wrapper() { # <adapter> <CLI> <variable naming the CLI>
  cat > "$res/adapters/bin/$1" <<SH
#!/bin/sh
here=\$(cd "\$(dirname "\$0")/.." && pwd)
if [ -z "\${$3:-}" ]; then
  $3=\$(command -v $2) || {
    echo "$2 no está instalado, o no está en tu PATH" >&2
    exit 127
  }
  export $3
fi
exec "\$here/node" "\$here/node_modules/@agentclientprotocol/$1/dist/index.js" "\$@"
SH
  chmod 755 "$res/adapters/bin/$1"
}
wrapper claude-agent-acp claude CLAUDE_CODE_EXECUTABLE
wrapper codex-acp codex CODEX_PATH

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>HConsole</string>
  <key>CFBundleDisplayName</key><string>HConsole</string>
  <key>CFBundleIdentifier</key><string>com.orinocostudios.hconsole</string>
  <key>CFBundleExecutable</key><string>hconsole</string>
  <key>CFBundleIconFile</key><string>HConsole</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.5</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>Un programa que ejecutas en HConsole quiere controlar otra app.</string>
</dict></plist>
PLIST

# Inside out; Node keeps its maker's signature.
for bin in "$app/Contents/MacOS/orinoco-remote" "$app"; do
  if [ "$identity" = - ]; then
    codesign --force --sign - "$bin"
  else
    codesign --force --options runtime --timestamp --sign "$identity" "$bin"
  fi
done
codesign --verify --deep --strict "$app"

dmg=$root/dist/HConsole-$version-$arch.dmg
stage=$(mktemp -d); trap 'rm -rf "$stage" "$stage.dmg"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
# Two steps: LZMA straight from `create` comes out twice the size.
hdiutil create -quiet -volname "HConsole $version" -srcfolder "$stage" -format UDRO "$stage.dmg"
hdiutil convert -quiet -ov "$stage.dmg" -format ULMO -o "$dmg"
# The landing page links to it.
mkdir -p web/descargas
cp "$dmg" web/descargas/
du -sh "$app" "$dmg"
