#!/bin/sh
set -eu
# Keep the existing npm shortcut on the same native validation and rollback path.
exec "$HOME/.local/lib/umbra/umbra-native" setup "$@"
