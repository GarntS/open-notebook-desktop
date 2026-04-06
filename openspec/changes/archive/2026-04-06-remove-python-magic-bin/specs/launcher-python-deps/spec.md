## ADDED Requirements

### Requirement: Bootstrap installs only upstream-managed Python dependencies

The launcher SHALL install `uv` into the managed Python runtime and SHALL run
`uv sync` against the vendored Open Notebook source during first-run bootstrap.
The launcher SHALL NOT run any supplemental installation step for
`python-magic-bin`, `python-magic`, or any launcher-managed `libmagic` shim.

#### Scenario: First-run bootstrap excludes supplemental MIME packages

- **WHEN** the launcher installs Python dependencies during bootstrap
- **THEN** it installs `uv`, runs `uv sync`, and performs no additional
  `python-magic-bin` or `python-magic` install step

### Requirement: Update refreshes only upstream-managed Python dependencies

The launcher SHALL refresh Python dependencies during `--update` by running
`uv sync` against the vendored Open Notebook source. The launcher SHALL NOT run
any supplemental installation step for `python-magic-bin`, `python-magic`, or
any launcher-managed `libmagic` shim as part of update processing.

#### Scenario: Update flow excludes supplemental MIME packages

- **WHEN** the launcher refreshes Python dependencies during `--update`
- **THEN** it runs `uv sync` and performs no additional
  `python-magic-bin` or `python-magic` install step

### Requirement: Launcher does not branch by platform for MIME support packages

The launcher SHALL NOT add OS- or architecture-specific Python support package
installs for `python-magic-bin` or any equivalent launcher-managed `libmagic`
shim.

#### Scenario: Platform-specific package selection is not used

- **WHEN** the launcher chooses Python dependency installation behavior on any
  supported platform
- **THEN** that behavior does not include platform-specific selection of
  `python-magic-bin` or equivalent support packages

### Requirement: Launcher relies on current upstream ingest dependencies

The launcher SHALL rely on the current upstream Open Notebook dependency graph
and `content-core` behavior for file-type handling instead of managing a
separate MIME-detection package policy of its own.

#### Scenario: Launcher dependency policy defers to upstream ingest path

- **WHEN** the launcher prepares the vendored Open Notebook runtime
- **THEN** it does not add a separate launcher-managed MIME-detection dependency
  beyond the upstream environment resolved by `uv sync`
