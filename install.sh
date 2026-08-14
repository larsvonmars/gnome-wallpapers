#!/usr/bin/env sh
set -e

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"

SCHEMA_DIR="$DATA_HOME/glib-2.0/schemas"
mkdir -p "$SCHEMA_DIR"
cp data/io.github.gnomewallpapers.gschema.xml "$SCHEMA_DIR/"
glib-compile-schemas "$SCHEMA_DIR"
echo "GSettings schema installed to $SCHEMA_DIR"

EXT_UUID="permonitor-wallpapers@gnome-wallpapers"
EXT_DIR="$DATA_HOME/gnome-shell/extensions/$EXT_UUID"
mkdir -p "$EXT_DIR"
cp extension/metadata.json extension/extension.js "$EXT_DIR/"
echo "GNOME Shell extension installed to $EXT_DIR"
echo
echo "Enable the extension (after restarting GNOME Shell) with:"
echo "  gnome-extensions enable $EXT_UUID"
