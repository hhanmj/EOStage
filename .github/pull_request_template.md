## Summary

<!-- Briefly describe what this PR changes and why. Link related issues (e.g., Closes #12). -->
- **Purpose**:
- **Related Issue**:

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Refactor / cleanup
- [ ] Documentation

## Scope of Changes

<!-- Explicitly note any changes to dependencies, build configs, or existing tests. -->
- **Core Modules / Files**:
- **Dependency or Config Changes**: None / Yes (explain why)
- **Existing Test Changes**: None / Yes (explain why existing tests were modified)

## Verification

<!-- Check only commands actually executed; mark skipped items as "Not run" — do not fabricate results. -->
- [ ] `cd ui && npm run check && npm test && npm run build:tauri`
- [ ] `node scripts/check_tauri_single_host_bundle.mjs`
- [ ] `cargo fmt --all -- --check && cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `cargo test --locked --workspace -- --test-threads=1`
- [ ] `python3 scripts/check_ascii_quotes.py && python3 scripts/check_public_hygiene.py`
- [ ] `python3 scripts/audit_tauri_host_licenses.py --mode distribution`

## Risks & Review Focus

<!-- Note edge cases, Windows/cross-platform caveats, uncovered paths, or areas needing close review. Write "None" if N/A. -->
-

## Checklist

- [ ] No unrelated files modified or existing code reformatted unnecessarily.
- [ ] No new lint/type suppressions (`@ts-ignore`, `any`, `eslint-disable`, `#[allow(...)]`), swallowed errors, or unsafe `unwrap()` shortcuts.
- [ ] No existing test assertions weakened or unrelated tests skipped/ignored.
- [ ] No credentials, personal paths, leftover debug/mock data, or unlicensed third-party code/assets were added.
- [ ] Any third-party code adaptation is documented in `THIRD-PARTY-NOTICES.md`.
- [ ] Commits are signed off per DCO 1.1 (`git commit -s`).
