#!/bin/sh
# bundle-adapters.sh <dir>: the ACP adapters and a Node to run them, for a
# package. Not the agents' CLIs: the user installs and signs in to those.
set -eu
cd "$(dirname "$0")/.."
to=$1
mkdir -p "$to/bin"
# Minus the 650 MB of agents npm brings along.
cp adapters/package.json adapters/package-lock.json "$to/"
npm ci --prefix "$to" --omit=dev --ignore-scripts --no-fund --no-audit
rm -rf "$to"/node_modules/@openai/codex* \
  "$to"/node_modules/@anthropic-ai/claude-agent-sdk-* \
  "$to"/node_modules/.bin
cp "$(node -p process.execPath)" "$to/node"
chmod 755 "$to/node"

wrapper() { # <adapter> <CLI> <variable naming the CLI>
  cat > "$to/bin/$1" <<SH
#!/bin/sh
here=\$(cd "\$(dirname "\$0")/.." && pwd)
if [ -z "\${$3:-}" ]; then
  $3=\$(command -v $2) || {
    echo "$2 is not installed, or not in your PATH" >&2
    exit 127
  }
  export $3
fi
exec "\$here/node" "\$here/node_modules/@agentclientprotocol/$1/dist/index.js" "\$@"
SH
  chmod 755 "$to/bin/$1"
}
wrapper claude-agent-acp claude CLAUDE_CODE_EXECUTABLE
wrapper codex-acp codex CODEX_PATH
