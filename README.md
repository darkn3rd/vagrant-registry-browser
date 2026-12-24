# Vagrant Registry Browser (`vrb`)

Terminal UI (ratatui) for browsing the public Vagrant box registry
(`vagrantcloud.com/api/v2`, the API behind
`portal.cloud.hashicorp.com/vagrant/discover`).

![Browsing bento and generic boxes and opening their pages to see providers and architectures](docs/demo.gif)

```
vrb [QUERY] [--user ORG] [--download-dir DIR] [--export-bin PATH]
```

From a checkout, `cargo run --release -- [ARGS]` does the same.

## Install

Each [release](https://github.com/darkn3rd/vagrant-registry-browser/releases)
has these archives:

| Platform | Archive |
|---|---|
| Linux x86_64, any distro (static, musl) | `vrb-x86_64-unknown-linux-musl.tar.xz` |
| macOS, Intel and Apple Silicon (universal) | `vrb-universal-apple-darwin.tar.xz` |
| macOS, Intel only | `vrb-x86_64-apple-darwin.tar.xz` |
| macOS, Apple Silicon only | `vrb-aarch64-apple-darwin.tar.xz` |
| Windows x86_64 | `vrb-x86_64-pc-windows-msvc.zip` |

The install scripts pick the right archive and put `vrb` in `~/.cargo/bin`:

```
# Linux and macOS
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/darkn3rd/vagrant-registry-browser/releases/latest/download/vrb-installer.sh | sh
```

```
# Windows (PowerShell)
powershell -ExecutionPolicy Bypass -c "irm https://github.com/darkn3rd/vagrant-registry-browser/releases/latest/download/vrb-installer.ps1 | iex"
```

On macOS, a binary downloaded with a browser is quarantined by Gatekeeper,
because it is not signed. Clear the flag with
`xattr -d com.apple.quarantine vrb`, or use the install
script, which is not affected.

## Setup

[mise](https://mise.jdx.dev) installs the dev tools listed in `mise.toml`:
Rust with rustfmt and clippy, and `vagrant-registry-export`. On MSYS2 it also
installs winpty with pacman.

```
mise install
mise run doctor    # checks tools, Vagrant, winpty and the registry API
```

Run `mise activate` in your shell profile to put these tools on `PATH`.

## What it does

- Search the registry, load more results (`n`, up to 200 boxes), sort
  (downloads, updated, created, name, version), filter by provider,
  architecture and text.
- List every box of one user or org (`u`, or `--user bento`). A few users,
  such as `generic`, have a list too large for the API. The app then shows
  the boxes a search finds, which can take half a minute.
- Search within one group from `/` (or the `QUERY` argument):

  | Type                  | Shows                                           |
  |-----------------------|-------------------------------------------------|
  | `bento/` or `^bento`  | every box in `bento`                            |
  | `bento/ubuntu*26.04*` | boxes in `bento` whose names match              |
  | `ubuntu*26.04*`       | registry search, then only names that match     |
  | `bento/ubuntu-26.04`  | that box's page                                 |

  `*` matches any run of characters, `?` one character; case is ignored.
  Press `s` to sort by updated or created to see the newest first.
- Send few requests, since the registry limits how many it answers:
  - Searches, group lists and box pages are kept in memory for 10 minutes.
    Press `R` to load them again.
  - When every match is already loaded, sorting, the provider filter and a
    narrower wildcard search use the loaded boxes. When only the first
    results are loaded, they search again so that no match is missed.
  - If the registry limits requests, the list stays, the title bar counts
    down, and no request is sent until then.
- Mark several boxes (`space`, `v`) and act on all of them at once.
- Box page: versions, providers per version, architectures, checksums,
  download URLs and descriptions.
- Actions:
  - `d` download the selected provider's `.box` file, with progress
    (default path `boxes/<user>/<box>/<version>/<provider>-<arch>.box`).
  - `b` run `vagrant box add` for the selected version, provider and arch.
  - `i` write a Vagrantfile. Several marked boxes give a multi-machine one.
  - `x` export with
    [vagrant-registry-export](https://github.com/hashicorp/vagrant-registry-export).
    If the tool is not on `PATH`, the commands are shown and logged instead.
  - `o` open the box page in a web browser.

Every write and every command asks for confirmation first. Press `?` for
all keys and `l` for the log.

## MSYS2 / Git Bash (mintty)

mintty does not pass key presses to Windows console programs. When the app
sees it is running in mintty, it re-runs itself under `winpty`, so install
that first in MSYS2 (`mise install` does it, or `pacman -S winpty`; Git
Bash already has it). Windows
Terminal needs none of this. Set `VRB_NO_WINPTY=1` to turn the relaunch off.

## Build and run

`make` builds, runs and releases; it does not install anything.

```
make build | release | run ARGS="--user bento"
make test                  # offline tests
make test-live             # also hits the live registry
make check                 # fmt-check, lint (clippy) and test
```

## Releasing

Releases are built by [dist](https://opensource.axo.dev/cargo-dist/)
(`mise install` installs it). `.github/workflows/release.yml` builds every
target on native GitHub runners and publishes a GitHub Release when a version
tag is pushed:

```
# bump version in Cargo.toml, commit, then:
git tag v0.2.0
git push origin v0.2.0
```

On pull requests the same workflow builds every target without publishing.
dist has no universal macOS build, so
`.github/workflows/build-universal-macos.yml` joins the two macOS builds with
`lipo`; release.yml runs it as a custom job. Targets and
installers are set in `dist-workspace.toml`; after changing them, or after
updating dist (keep `mise.toml` and `cargo-dist-version` in step), run
`dist generate` to rewrite the workflow. `dist build` builds the archive for
this machine into `target/distrib/`.
