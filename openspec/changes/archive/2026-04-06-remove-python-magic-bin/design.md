## Context

The launcher currently contains an optional support-package path that installs
`python-magic-bin` on selected platforms. Repo-local OpenSpec materials mirror
that behavior in bootstrap, update, and platform notes. At the same time, the
current Open Notebook ingest path runs through `content-core`, and the launcher
no longer needs to manage a separate `libmagic` policy to bootstrap the
vendored app.

## Goals / Non-Goals

**Goals:**

- Remove launcher-managed `python-magic-bin` installation from both bootstrap
  and update flows.
- Remove launcher-side platform branching tied to `python-magic-bin`.
- Align the spec and design record with the current `content-core`-based ingest
  path.

**Non-Goals:**

- Modify upstream Open Notebook source code or upstream documentation.
- Add a new replacement package or launcher-managed `libmagic` bundle.
- Prove every supported document format through a new ingest matrix in this
  change.

## Decisions

### Remove the optional support-package hook instead of replacing it

The implementation should delete the launcher hook that conditionally installs
`python-magic-bin` rather than swapping it for another support package. This
keeps the launcher's Python dependency policy minimal and avoids carrying a
launcher-specific MIME-detection contract.

Alternative considered: replace `python-magic-bin` with another bundled
package or launcher-managed `libmagic` solution. Rejected because the current
runtime path no longer justifies an extra launcher-owned dependency layer.

### Treat `content-core` as the active ingest path

This change assumes the active Open Notebook ingest path is the current
`content-core` flow and treats that as the source of truth for file-type
handling. The launcher's job is to materialize the upstream environment, not to
override it with an extra MIME package policy.

Alternative considered: preserve the launcher install as defensive redundancy.
Rejected because it encodes outdated behavior and keeps platform-specific logic
alive without evidence that the launcher needs it.

### Apply one dependency policy to bootstrap and update

Bootstrap and `--update` should use the same Python dependency policy: install
`uv`, run `uv sync`, and stop there. Splitting the two paths would keep the
spec inconsistent and invite future drift.

Alternative considered: limit the change to first-run bootstrap. Rejected
because the update flow currently carries the same outdated assumption.

### Use code-path proof and targeted tests as validation

Validation for this change should focus on the launcher command path and
targeted bootstrap tests rather than introducing a broad ingest matrix. The
goal is to remove launcher-managed package policy, not to redefine upstream
format support.

Alternative considered: require a representative document ingest matrix before
removing `python-magic-bin`. Rejected for this change because it expands scope
well beyond the launcher behavior being corrected.

## Risks / Trade-offs

- [Risk] Upstream could reintroduce a real runtime dependency on
  `python-magic` later. → Mitigation: keep the new change scoped so a future
  dependency-policy change can be proposed cleanly if upstream behavior changes.
- [Risk] Some legacy or edge-case formats may have narrower behavior than older
  assumptions implied. → Mitigation: do not promise launcher-managed fallback
  support beyond the current upstream dependency graph.
- [Risk] Existing historical OpenSpec materials still describe the old
  `python-magic-bin` path. → Mitigation: update active implementation-facing
  references as part of this change and leave archived history untouched.

## Migration Plan

Implementation should remove the supplemental package install and platform hook,
update the repo-local spec/design text that prescribes it, and adjust tests to
assert the new command sequence. No data migration or user-config migration is
required.

## Open Questions

None.
