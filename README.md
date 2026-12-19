# vagrant_registry_browser

Terminal UI (ratatui) for browsing the public Vagrant box registry
(`vagrantcloud.com/api/v2`, the API behind
`portal.cloud.hashicorp.com/vagrant/discover`).

```
cargo run --release -- [QUERY] [--user ORG] [--download-dir DIR] [--export-bin PATH]
```

## What it does

- Search the registry, page through results, sort (downloads, updated,
  created, name, version), filter by provider, architecture and text.
- List every box of one user or org (`u`, or `--user bento`).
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

## Tests

```
cargo test                 # offline
cargo test -- --ignored    # also hits the live registry
```
