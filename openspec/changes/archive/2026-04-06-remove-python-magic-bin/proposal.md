## Why

The launcher still installs `python-magic-bin` based on an older `libmagic`
assumption, but the current Open Notebook ingest path runs through
`content-core` and no longer needs the launcher to manage that extra package.
Keeping the install step adds platform-specific behavior to bootstrap and
update flows that no longer matches the active dependency path.

## What Changes

- Define launcher-managed Python dependency installation behavior for both
  first-run bootstrap and `--update`.
- Remove the launcher's requirement to install `python-magic-bin`,
  `python-magic`, or any launcher-managed `libmagic` shim.
- Remove OS- and arch-specific package-install branching tied to
  `python-magic-bin`.
- Align future implementation and repo-local specs with the current
  `content-core`-based ingest path.

## Capabilities

### New Capabilities

- `launcher-python-deps`: Defines the Python dependency installation contract
  for launcher bootstrap and update flows.

### Modified Capabilities

None.

## Impact

- `src/bootstrap.rs` bootstrap and update dependency-installation paths
- Bootstrap-related unit tests that currently assert platform-aware support
  packages
- Repo-local OpenSpec materials that still prescribe launcher-managed
  `python-magic-bin` behavior
- No public API changes and no upstream Open Notebook source changes
