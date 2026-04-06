## 1. Remove Launcher Support-Package Logic

- [x] 1.1 Remove the optional `python-magic-bin` support-package helper and any platform-specific selection logic from launcher bootstrap code.
- [x] 1.2 Remove the supplemental `python-magic-bin` install step from both first-run bootstrap and `--update` dependency refresh paths.

## 2. Align Specs And Documentation

- [x] 2.1 Update active repo-local OpenSpec materials that still prescribe launcher-managed `python-magic-bin` or `libmagic` behavior.
- [x] 2.2 Ensure the launcher dependency policy is described consistently as `uv` plus `uv sync` with no extra MIME support package step.

## 3. Verify The New Dependency Policy

- [x] 3.1 Replace bootstrap tests that assert platform-aware support-package behavior with tests that assert no extra MIME package is installed.
- [x] 3.2 Run targeted bootstrap-related tests and a repo search to confirm active implementation-facing references no longer prescribe `python-magic-bin`.
