#!/usr/bin/env bash
# Checks the tools this project builds with and the ones the app calls at run time.
# Exits non-zero when the project cannot be built, or cannot take key presses here.

set -u

API="https://vagrantcloud.com/api/v2/search?q=ubuntu&limit=1"
MIN_RUST="1.85"

failures=0
warnings=0

if [ -t 1 ]; then
    GREEN=$'\033[32m' YELLOW=$'\033[33m' RED=$'\033[31m' BOLD=$'\033[1m' RESET=$'\033[0m'
else
    GREEN='' YELLOW='' RED='' BOLD='' RESET=''
fi

ok()   { printf '  %s✔%s %-26s %s\n' "$GREEN" "$RESET" "$1" "$2"; }
warn() { printf '  %s!%s %-26s %s\n' "$YELLOW" "$RESET" "$1" "$2"; warnings=$((warnings + 1)); }
fail() { printf '  %s✘%s %-26s %s\n' "$RED" "$RESET" "$1" "$2"; failures=$((failures + 1)); }
section() { printf '\n%s%s%s\n' "$BOLD" "$1" "$RESET"; }

have() { command -v "$1" >/dev/null 2>&1; }

# First line of a command's output, or nothing when it fails.
first_line() { "$@" 2>/dev/null | head -n 1; }

# Prints the first x.y[.z] found in its input.
semver() { grep -oE '[0-9]+\.[0-9]+(\.[0-9]+)?' | head -n 1; }

version_ge() {
    [ "$(printf '%s\n%s\n' "$2" "$1" | sort -t. -k1,1n -k2,2n -k3,3n | head -n 1)" = "$2" ]
}

is_windows() {
    case "$(uname -s 2>/dev/null)" in MINGW* | MSYS* | CYGWIN*) return 0 ;; esac
    [ "${OS:-}" = "Windows_NT" ]
}

section "Build"
if have cargo && have rustc; then
    rv=$(first_line rustc --version | semver)
    if [ -z "$rv" ]; then
        warn "rustc" "found at $(command -v rustc), version unknown"
    elif version_ge "$rv" "$MIN_RUST"; then
        ok "rustc $rv" "$(command -v rustc)"
    else
        fail "rustc $rv" "need $MIN_RUST or newer (edition 2024): mise install"
    fi
    ok "cargo" "$(command -v cargo)"
else
    fail "cargo / rustc" "not found: mise install, or https://rustup.rs"
fi

if have cargo && cargo fmt --version >/dev/null 2>&1; then
    ok "rustfmt" "$(first_line cargo fmt --version)"
else
    warn "rustfmt" "missing, make fmt won't work: mise install"
fi
if have cargo && cargo clippy --version >/dev/null 2>&1; then
    ok "clippy" "$(first_line cargo clippy --version)"
else
    warn "clippy" "missing, make lint won't work: mise install"
fi

if have make; then
    ok "make" "$(first_line make --version)"
else
    warn "make" "not found"
fi

if have mise; then
    ok "mise" "$(first_line mise --version)"
    missing=$(cd "$(dirname "$0")/.." && mise install --dry-run 2>&1 | grep -c 'would install')
    if [ "${missing:-0}" -gt 0 ]; then
        warn "mise tools" "$missing tool(s) from mise.toml not installed: mise install"
    else
        ok "mise tools" "everything in mise.toml is installed"
    fi
else
    warn "mise" "not found; mise.toml lists the dev tools: https://mise.jdx.dev"
fi

section "Used by the app"
if have vagrant; then
    vv=$(first_line vagrant --version | semver)
    if [ -n "$vv" ] && ! version_ge "$vv" "2.4"; then
        warn "vagrant $vv" "box add with --architecture needs 2.4 or newer"
    else
        ok "vagrant ${vv:-}" "box add (key b)"
    fi
else
    warn "vagrant" "not found; box add (key b) is disabled"
fi

if have vagrant-registry-export; then
    ok "vagrant-registry-export" "$(command -v vagrant-registry-export)"
elif have mise && mise which vagrant-registry-export >/dev/null 2>&1; then
    warn "vagrant-registry-export" "installed by mise but not on PATH: mise activate"
else
    warn "vagrant-registry-export" "not found; export (key x) only shows commands: mise install"
fi

if is_windows && [ -n "${MSYSTEM:-}" ]; then
    in_mintty=false
    [ "${TERM_PROGRAM:-}" = "mintty" ] && in_mintty=true
    if have pacman; then
        ok "MSYS2" "$MSYSTEM environment"
        get_winpty="pacman -S winpty (or: mise run winpty)"
    else
        ok "Git Bash / MinGW" "$MSYSTEM environment"
        get_winpty="install winpty"
    fi
    if have winpty; then
        if $in_mintty; then
            ok "winpty" "mintty detected, the app re-runs itself under winpty"
        else
            ok "winpty" "$(command -v winpty)"
        fi
    elif $in_mintty; then
        fail "winpty" "mintty needs it for key presses: $get_winpty"
    else
        warn "winpty" "needed when running in mintty: $get_winpty"
    fi
fi

section "Network"
if have curl; then
    code=$(curl -s -o /dev/null -m 20 -w '%{http_code}' "$API" 2>/dev/null)
    if [ "$code" = "200" ]; then
        ok "registry API" "vagrantcloud.com reachable"
    else
        warn "registry API" "vagrantcloud.com answered ${code:-nothing} (HTTP status)"
    fi
else
    warn "registry API" "curl not found, not checked"
fi

printf '\n'
if [ "$failures" -gt 0 ]; then
    printf '%s%d problem(s)%s, %d warning(s)\n' "$RED" "$failures" "$RESET" "$warnings"
    exit 1
fi
printf '%sready%s, %d warning(s)\n' "$GREEN" "$RESET" "$warnings"
