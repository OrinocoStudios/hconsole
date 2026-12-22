#!/bin/sh
# Publishes web/ to https://hconsole.orinocostudios.org. Dokploy's app
# `hconsole-web` is an nginx over /opt/hconsole on the VPS (ssh host `vps`), so
# new files are live at once. After a change in deploy/nginx.conf, redeploy
# the app in Dokploy.
set -eu
cd "$(dirname "$0")/.."
ls web/descargas/*.dmg >/dev/null # tools/package-mac.sh makes it
ssh vps 'mkdir -p /opt/hconsole/html /opt/hconsole/conf'
rsync -rptz --exclude .DS_Store web/ vps:/opt/hconsole/html/
rsync -pt deploy/nginx.conf vps:/opt/hconsole/conf/default.conf
