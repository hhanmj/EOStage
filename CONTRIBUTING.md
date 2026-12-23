# Contributing to EOStage

**English** · [简体中文](CONTRIBUTING.zh-CN.md)

## Welcome & How to Participate

Thank you for your interest in **EOStage**! Whether you are a remote-sensing researcher, GIS practitioner, or software engineer, we welcome constructive issues, domain proposals, and pull requests. Please follow our [Code of Conduct](CODE_OF_CONDUCT.md) in all interactions.

Start by opening the issue template that best fits your topic:

- [Report a Bug](https://github.com/hhanmj/EOStage/issues/new?template=bug_report.yml) — reproducible bugs, download failures, UI glitches, or platform issues.
- [Request a Feature](https://github.com/hhanmj/EOStage/issues/new?template=feature_request.yml) — workflow improvements, desktop capabilities, or UX enhancements.
- [Research / Data Source Proposal](https://github.com/hhanmj/EOStage/issues/new?template=research_proposal.yml) — new Earth observation datasets, scientific product support, or remote-sensing methodology ideas.

## What Contributions Are Welcome

Both engineering and domain-focused contributions are highly valued:

- **Bug Fixes & Tests:** Focused Rust, Tauri, or React/TypeScript fixes backed by unit or interaction tests.
- **Remote-Sensing Data Sources (`data-source`):** Adding or refining Earth observation providers, search filters, spatial subsetting, or delivery modes.
- **Remote-Sensing Expert Skills (`skill` / `SKILL.md`):** Structured, scientifically grounded geoscience workflows and helper scripts (see [Contributing Skills & Plugins](#contributing-skills--plugins) below).
- **UI/UX & Localization (`zh-CN` / `en` / `ja`):** Accessibility, map interaction polish, and accurate domain terminology across supported UI languages.
- **Documentation & Reproducible Workflows:** Guides, dataset notes, troubleshooting tips, and clear end-to-end research recipes.

Looking for a place to start? Browse open [`good first issue`](https://github.com/hhanmj/EOStage/labels/good%20first%20issue) and `help wanted` issues.

## Contributor Recognition & PR Quality Standards

- **Contributor Recognition:** Every well-structured PR with practical value that passes review and CI and is merged into `main` preserves Git author attribution, so eligible contributors appear in [GitHub Contributors](https://github.com/hhanmj/EOStage/graphs/contributors) and the README Contributors wall (subject to GitHub's linked commit email and contributor graph rules).
- **Scope Alignment:** Documentation improvements, translations, and small focused bug fixes may open a PR directly. For larger features, new providers, or architectural changes, please open an Issue first so we can align on design and scope before you invest significant effort.
- **Quality Bar:** To keep reviews fast and meaningful for everyone, we politely decline drive-by or low-value PRs—such as meaningless formatting churn, split micro-typo PRs, unverified raw AI-generated code dumps, or PRs missing clear motivation, reproduction steps, or verification notes.

## Local Development & Verification

EOStage is a Rust + Tauri 2 desktop application with a React + TypeScript frontend (`ui/`).

1. Read [docs/README.md](docs/README.md) for the documentation index and local development guides.
2. Read [docs/code-standards.md](docs/code-standards.md) and [docs/architecture/repository-map.md](docs/architecture/repository-map.md) before making structural changes.
3. For optional Stage-2 onboarding HD atlas pack hosting and desktop CSP allowlist details, see [docs/onboarding-atlas-cdn.md](docs/onboarding-atlas-cdn.md).

Before opening a pull request, please verify your changes locally:

```bash
# Frontend checks
cd ui && npm run check && npm test && npm run build:tauri && cd ..

# Rust workspace checks (optional runtime/gis tests report cleanly as ignored)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1

# Optional strict native GIS regression suite (when runtime/gis is installed)
INSAR_GIS_RUNTIME_ROOT=/path/to/runtime/gis bash scripts/run_native_gis_tests.sh

# Public hygiene, license & CDN/CSP consistency checks
python3 scripts/check_public_hygiene.py
python3 scripts/audit_tauri_host_licenses.py --mode distribution
node scripts/check_atlas_cdn_csp.mjs

# GeoAgent declarative evaluation suite (offline replay, zero model cost)
cargo build --locked -p insar-agent --bin eval_replay
python3 scripts/run_evals.py --mode replay
python3 -m unittest discover -s scripts/tests
```

See [evals/README.md](evals/README.md) for the eval case contract and authoring guide.

## Contributing Rules

- **Minimal, Focused Changes:** Keep each PR scoped to one clear bug fix or feature with matching unit/interaction tests.
- **Scientific & Data Integrity:** Never fabricate metadata, bypass credential redaction, or silently substitute distinct scientific products.
- **Third-Party Code & Licensing:** All contributions must be compatible with **GPL-3.0-or-later**. Do not copy unlicensed third-party code or assets into the repository; any properly licensed external adaptation must be recorded in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
- **Developer Certificate of Origin (DCO 1.1):** External contributions are accepted under DCO 1.1. Sign off every commit with `git commit -s`:

  ```bash
  git commit -s -m "docs: clarify local verification steps"
  # Appends: Signed-off-by: Your Name <you@example.com>
  ```

## Contributing Skills & Plugins

EOStage enforces strict five-layer boundaries (see [PRODUCT.md](PRODUCT.md#extension-skill-plugin-mcp--runtime-component-principles)):

- **Skills (`SKILL.md`):** Canonical instructions MUST be structured English specifying trigger conditions, inputs/units, decision rules, failure/stop conditions, deliverable, and verification protocol, accompanied by localized card metadata (`zh-CN`, `en`, `ja`) and worked + adverse test examples. Do not submit short persona prompts or pure textbook excerpts as standalone skills.
- **Plugins:** Must bundle at least one genuinely executable capability verified end-to-end through EOStage (real MCP server, bounded adapter, or reviewed script runner) plus a minimal fixture and complete package integrity coverage; methodology-only submissions belong under **Skills**, never **Plugins**.
- **MCP Connectors & Runtime Components:** Only declare real MCP stdio/Streamable HTTP endpoints (not `tauri://` internal wrappers) and declare shared heavy runtime dependencies (GDAL/PROJ, vertical grids) by component ID without duplicating binaries.
