import assert from "node:assert/strict";
import { access, readdir, readFile, stat } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { assertDesktopAtlasCdnCspConsistency } from "./check_atlas_cdn_csp.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

async function filesUnder(directory) {
  const entries = await readdir(directory, { withFileTypes: true });
  const files = [];
  for (const entry of entries) {
    const absolute = path.join(directory, entry.name);
    if (entry.isDirectory()) files.push(...(await filesUnder(absolute)));
    else files.push(absolute);
  }
  return files.sort();
}

async function graphText(directory) {
  const files = await filesUnder(directory);
  return (await Promise.all(files.map((file) => readFile(file, "utf8")))).join("\n");
}

const directory = path.join(root, "ui", "dist-tauri");
await access(path.join(directory, "index.html"));
const outputFiles = await filesUnder(directory);
assert.ok(
  outputFiles.some((file) => path.basename(file) === "index.html"),
  "missing Tauri production HTML entry: index.html",
);
assert.ok(
  !outputFiles.some((file) => path.basename(file) === "tauri.html"),
  "Tauri production output must expose index.html, not tauri.html",
);
const text = await graphText(directory);
const [buildScript, workerRuntime, componentContract] = await Promise.all([
  readFile(path.join(root, "src-tauri", "build.rs"), "utf8"),
  readFile(path.join(root, "src-tauri", "src", "compat_worker.rs"), "utf8"),
  readFile(path.join(root, "contracts", "compat-worker-component.v1.json"), "utf8"),
]);
const contract = JSON.parse(componentContract);
for (const field of [
  "component_id",
  "protocol",
  "relative_path",
  "executable_name",
  "version",
  "sha256",
  "supported_operations",
  "offline_only",
  "store_access",
  "credential_access",
  "download_queue_access",
  "lifecycle_owner",
  "task_id_owner",
]) {
  assert.ok(Object.hasOwn(contract, field), `missing Worker component contract field: ${field}`);
}
assert.equal(contract.lifecycle_owner, "tauri");
assert.equal(contract.task_id_owner, "application_service");
assert.doesNotMatch(buildScript, /include_bytes!|EOSTAGE_COMPAT_WORKER_EXE/);
assert.doesNotMatch(workerRuntime, /WORKER_BYTES|extract_embedded_worker|temp_dir\(\)/);
assert.match(workerRuntime, /join\("runtime"\)/);
assert.match(workerRuntime, /join\("compat-worker"\)/);

for (const marker of [
  "Workbench",
  "application_catalog_search_and_freeze",
  "application_aoi_import",
  "application_aoi_normalize",
  "application_admin_boundary_search",
  "application_gacos_plan",
  "application_gacos_dry_run",
  "application_report_generate",
]) {
  assert.match(text, new RegExp(marker), `missing single-host marker: ${marker}`);
}
for (const forbidden of [
  "application_service_restore",
  "compatibility_worker_call",
  "m1Snapshot",
]) {
  assert.doesNotMatch(text, new RegExp(forbidden), `forbidden normal production marker: ${forbidden}`);
}
for (const marker of [
  "tauriFoundationMain",
  "TauriFoundationShell",
  "tauriM1Main",
  "Browser Fixture",
  "Desktop shell bridge is unavailable",
  "Desktop application service is unavailable",
  "Desktop compatibility Worker is unavailable",
  "pywebview application service route is not enabled",
]) {
  assert.doesNotMatch(text, new RegExp(marker), `forbidden formal bundle marker: ${marker}`);
}

for (const forbiddenAtlas of [
  "\"/atlas-cdn/v2/",
  "'/atlas-cdn/v2/",
]) {
  assert.ok(
    !text.includes(forbiddenAtlas),
    `unconfigured Tauri bundle must not emit hardcoded ${forbiddenAtlas} requests`
  );
}
assert.ok(
  !outputFiles.some((file) => /(?:^|[\\/])atlas-cdn(?:-pack)?(?:[\\/]|$)/.test(file)),
  "Tauri dist-tauri must not bundle atlas-cdn-pack assets"
);
assertDesktopAtlasCdnCspConsistency({
  repoRoot: root,
  rawBase: process.env.VITE_EO_ATLAS_CDN_BASE_URL ?? "https://earth.eostage.org/atlas-cdn",
  mode: "build",
});

// Lazy built-in skills payload budget and chunk isolation (Item 156).
const MAX_SKILL_PAYLOAD_CHUNK_BYTES = 1536 * 1024;
const SKILL_PAYLOAD_CHUNK_RE = /^geoscienceSkillsPayloads-[A-Za-z0-9_-]+\.js$/;
const SKILL_PAYLOAD_ONLY_MARKERS = [
  "sys.dont_write_bytecode",
  "Spatial cross-validation protocol",
];

const assetsDirectory = path.join(directory, "assets");
const assetFiles = (
  await readdir(assetsDirectory, { withFileTypes: true })
)
  .filter((entry) => entry.isFile())
  .map((entry) => path.join(assetsDirectory, entry.name));
const payloadChunks = assetFiles.filter((file) =>
  SKILL_PAYLOAD_CHUNK_RE.test(path.basename(file))
);
assert.ok(
  payloadChunks.length >= 1,
  "missing lazy geoscience skills payload chunk (assets/geoscienceSkillsPayloads-*.js)"
);

const indexHtml = await readFile(path.join(directory, "index.html"), "utf8");
const entrySrcMatch = indexHtml.match(
  /<script[^>]+type="module"[^>]+src="\.\/([^"]+)"/
);
assert.ok(entrySrcMatch, "index.html must reference a module entry chunk");
const entryChunkPath = path.join(directory, entrySrcMatch[1]);
const entryChunk = await readFile(entryChunkPath, "utf8");
for (const marker of SKILL_PAYLOAD_ONLY_MARKERS) {
  assert.ok(
    !entryChunk.includes(marker),
    `main entry chunk must not inline lazy skills payload content (${marker})`
  );
}
assert.match(
  entryChunk,
  /geoscienceSkillsPayloads-[A-Za-z0-9_-]+\.js/,
  "main entry chunk must lazy-import the geoscience skills payload chunk"
);

for (const chunk of payloadChunks) {
  const chunkName = path.basename(chunk);
  const { size } = await stat(chunk);
  assert.ok(size > 0, `lazy skills payload chunk ${chunkName} is empty`);
  assert.ok(
    size <= MAX_SKILL_PAYLOAD_CHUNK_BYTES,
    `lazy skills payload chunk ${chunkName} is ${size} B, exceeding the 1.5 MB budget (${MAX_SKILL_PAYLOAD_CHUNK_BYTES} B)`
  );
  const content = await readFile(chunk, "utf8");
  assert.ok(
    content.includes("GEOSCIENCE_SKILL_PAYLOADS"),
    `lazy skills payload chunk ${chunkName} is missing the GEOSCIENCE_SKILL_PAYLOADS export`
  );
  for (const marker of SKILL_PAYLOAD_ONLY_MARKERS) {
    assert.ok(
      content.includes(marker),
      `lazy skills payload chunk ${chunkName} is missing expected SKILL.md payload content (${marker})`
    );
  }
}

for (const file of assetFiles) {
  if (!file.endsWith(".js") || payloadChunks.includes(file)) continue;
  const content = await readFile(file, "utf8");
  for (const marker of SKILL_PAYLOAD_ONLY_MARKERS) {
    assert.ok(
      !content.includes(marker),
      `chunk ${path.basename(file)} must not inline lazy skills payload content (${marker})`
    );
  }
}

console.log(
  "Tauri single-host bundle graph is business-capable and PyWebView-free (lazy skills payload chunk within 1.5 MB budget)."
);
