#!/bin/sh
# Rebuild and restart the app whenever source or manifests change. A build for developing keeps its own folders
# (zoe-dev: settings, session, vault, modules), apart from the installed app's: see scripts/dev-sandbox.sh.
# Needs bacon (cargo install --locked bacon, or brew install bacon); the job is `zoe` in bacon.toml.
cd "$(dirname "$0")" || exit 1
exec bacon zoe
