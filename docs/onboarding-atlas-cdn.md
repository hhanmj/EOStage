# Optional Stage-2 Onboarding HD Atlas Pack & Desktop CSP

EOStage ships with bundled onboarding globe textures and Stage-1 preview sprites (`ui/public/onboarding-globe/`, `ui/public/onboarding-stage1/`). The optional high-resolution Stage-2 photo archive (`v2/` referenced by `ui/src/components/desktop/onboarding/atlasCatalog.json`) is **not** distributed in the public repository; without it, the welcome dialog displays an explicit built-in fallback card with zero 404 requests.

If you self-host or test an external Stage-2 atlas pack matching `atlasCatalog.json`:

1. **Local dev preview only**: place your `v2/...` files under `atlas-cdn-pack/v2/` at the repository root (git-ignored and never bundled into `dist-tauri`). Vite enables `/atlas-cdn/` in `dev` / `dev:tauri` only when `atlas-cdn-pack/v2/` exists.
2. **Hosted HTTPS CDN (`VITE_EO_ATLAS_CDN_BASE_URL`)**: set `VITE_EO_ATLAS_CDN_BASE_URL=https://your-cdn.example/path` **and** explicitly allowlist that `https://` origin in:
   - `src-tauri/tauri.conf.json` (`app.security.csp.img-src`)
   - `src-tauri/tauri.dev.conf.json` (`app.security.devCsp.img-src`)
   - `src-tauri/tests/security_policy.rs` (`assert_reviewed_image_policy`)
   - `ui/src/shell/api/w53Thumbnails.test.ts` (`CSP_ALLOWED_IMAGE_HOSTS` alignment check)
   Vite builds and `scripts/check_atlas_cdn_csp.mjs` fail closed if `VITE_EO_ATLAS_CDN_BASE_URL` points to an origin missing from the Tauri CSP allowlist.
3. **Self-hosted licensing**: maintainers hosting an external pack are responsible for supplying appropriate imagery rights and attributions for their hosted assets.
