#!/usr/bin/env bash
# Installs winpty with pacman when running under MSYS2. Does nothing elsewhere:
# Git Bash ships winpty, and other terminals don't need it.

set -eu

if [ -z "${MSYSTEM:-}" ] || ! command -v pacman >/dev/null 2>&1; then
    echo "not MSYS2, winpty not needed"
    exit 0
fi
if command -v winpty >/dev/null 2>&1; then
    echo "winpty already installed: $(command -v winpty)"
    exit 0
fi
echo "MSYS2 ($MSYSTEM): installing winpty so the app gets key presses in mintty"
pacman -S --needed --noconfirm winpty
