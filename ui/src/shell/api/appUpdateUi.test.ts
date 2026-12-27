import assert from "node:assert/strict";
import test from "node:test";

import {
  resolveDisplayReleaseUrls,
  resolveManualDownloadLinks,
  sanitizeOfficialReleaseUrl,
  sanitizeReleaseTag,
  type AppUpdateCheckResultView,
} from "./appUpdateUi.ts";

const GITHUB_BASE = ["https:/", "github.com", "hhanmj", "EOStage", "releases"].join("/");
const GITCODE_BASE = ["https:/", "gitcode.com", "hhanmj", "EOStage", "releases"].join("/");

function sampleUpdate(
  overrides: Partial<AppUpdateCheckResultView> = {}
): AppUpdateCheckResultView {
  return {
    current_version: "0.1.4",
    latest_version: "v0.2.0",
    has_update: true,
    release_url: null,
    github_release_url: null,
    gitcode_release_url: null,
    release_notes: null,
    checked_at: "2026-12-27T00:00:00Z",
    status: "update_available",
    message_zh: "发现新版本",
    ...overrides,
  };
}

test("sanitizeOfficialReleaseUrl allows exact official github/gitcode release paths only", () => {
  assert.equal(
    sanitizeOfficialReleaseUrl(`${GITHUB_BASE}`, "github.com"),
    GITHUB_BASE
  );
  assert.equal(
    sanitizeOfficialReleaseUrl(`  ${GITHUB_BASE}/tag/v0.2.0  `, "github.com"),
    `${GITHUB_BASE}/tag/v0.2.0`
  );
  assert.equal(
    sanitizeOfficialReleaseUrl(`${GITCODE_BASE}/tag/v0.2.0`, "gitcode.com"),
    `${GITCODE_BASE}/tag/v0.2.0`
  );

  // Wrong expectedHost
  assert.equal(
    sanitizeOfficialReleaseUrl(`${GITHUB_BASE}/tag/v0.2.0`, "gitcode.com"),
    null
  );
  assert.equal(
    sanitizeOfficialReleaseUrl(`${GITCODE_BASE}/tag/v0.2.0`, "github.com"),
    null
  );

  // Rejected schemes, hosts, userinfo, ports, foreign repos, and traversal/control chars
  const rejectedGithub = [
    "javascript://gitcode.com/%0aalert(1)",
    "javascript://github.com/hhanmj/EOStage/releases",
    "file:///etc/passwd",
    "http://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
    "https://evil.example/github.com/hhanmj/EOStage/releases",
    "https://github.com.evil.example/hhanmj/EOStage/releases",
    "https://user:pass@github.com/hhanmj/EOStage/releases",
    "https://github.com:8443/hhanmj/EOStage/releases",
    "https://github.com/other/repo/releases",
    "https://github.com/hhanmj/EOStage/releases-evil",
    "https://github.com/hhanmj/EOStage/releases/../issues",
    "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0/..",
    "https://github.com/hhanmj/EOStage/releases//tag/v0.2.0",
    "https://github.com/hhanmj/EOStage/releases\\tag\\v0.2.0",
    "https://github.com/hhanmj/EOStage/releases/tag/%2e%2e/other",
    "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0\n",
    "https://github.com/hhanmj/EOStage/releases/tag/v0.2.0 evil",
  ];
  for (const candidate of rejectedGithub) {
    assert.equal(
      sanitizeOfficialReleaseUrl(candidate, "github.com"),
      null,
      `expected github sanitizer to reject: ${candidate}`
    );
  }

  const rejectedGitcode = [
    "javascript://gitcode.com/%0aalert(1)",
    "https://evil.example/gitcode.com",
    "https://gitcode.com/other/repo/releases",
    "file:///etc/passwd",
    "http://gitcode.com/hhanmj/EOStage/releases/tag/v0.2.0",
  ];
  for (const candidate of rejectedGitcode) {
    assert.equal(
      sanitizeOfficialReleaseUrl(candidate, "gitcode.com"),
      null,
      `expected gitcode sanitizer to reject: ${candidate}`
    );
  }
});

test("sanitizeReleaseTag accepts strict single-segment release tags and rejects traversal or query chars", () => {
  assert.equal(sanitizeReleaseTag("0.2.0"), "v0.2.0");
  assert.equal(sanitizeReleaseTag("v0.2.0-rc.1+build.4"), "v0.2.0-rc.1+build.4");
  assert.equal(sanitizeReleaseTag("V0.2.0_beta"), "v0.2.0_beta");

  const invalidTags = [
    "",
    "   ",
    "v",
    "0.2.0/../../other",
    "0.2.0?foo=bar",
    "0.2.0#frag",
    "0.2..0",
    "0.2.0\\evil",
    "0.2.0 evil",
    "0.2.0%2fother",
  ];
  for (const tag of invalidTags) {
    assert.equal(
      sanitizeReleaseTag(tag),
      null,
      `expected tag sanitizer to reject: ${tag}`
    );
  }
});

test("resolveManualDownloadLinks and resolveDisplayReleaseUrls reject untrusted URLs and malformed tags, falling back cleanly", () => {
  const malicious = sampleUpdate({
    latest_version: "0.2.0/../../other",
    release_url: "javascript://gitcode.com/%0aalert(1)",
    github_release_url: "https://github.com/other/repo/releases",
    gitcode_release_url: "https://evil.example/gitcode.com",
  });
  assert.deepEqual(resolveManualDownloadLinks(malicious), {
    gitcodeUrl: null,
    githubUrl: null,
  });
  assert.deepEqual(resolveDisplayReleaseUrls(malicious), {
    githubUrl: GITHUB_BASE,
    gitcodeUrl: GITCODE_BASE,
  });

  const queryTagAttack = sampleUpdate({
    latest_version: "0.2.0?foo=bar",
    release_url: "file:///etc/passwd",
  });
  assert.deepEqual(resolveManualDownloadLinks(queryTagAttack), {
    gitcodeUrl: null,
    githubUrl: null,
  });
  assert.deepEqual(resolveDisplayReleaseUrls(queryTagAttack), {
    githubUrl: GITHUB_BASE,
    gitcodeUrl: GITCODE_BASE,
  });

  const validTagBadUrls = sampleUpdate({
    latest_version: "0.2.0",
    release_url: "https://evil.example/gitcode.com",
    github_release_url: "http://github.com/hhanmj/EOStage/releases/tag/v0.2.0",
    gitcode_release_url: "https://gitcode.com/hhanmj/EOStage/releases/../other",
  });
  assert.deepEqual(resolveManualDownloadLinks(validTagBadUrls), {
    gitcodeUrl: null,
    githubUrl: null,
  });
  assert.deepEqual(resolveDisplayReleaseUrls(validTagBadUrls), {
    githubUrl: `${GITHUB_BASE}/tag/v0.2.0`,
    gitcodeUrl: `${GITCODE_BASE}/tag/v0.2.0`,
  });

  const validGitcodeReleaseUrl = sampleUpdate({
    latest_version: "v0.2.0",
    release_url: `${GITCODE_BASE}/tag/v0.2.0`,
  });
  assert.deepEqual(resolveManualDownloadLinks(validGitcodeReleaseUrl), {
    gitcodeUrl: `${GITCODE_BASE}/tag/v0.2.0`,
    githubUrl: null,
  });
  assert.deepEqual(resolveDisplayReleaseUrls(validGitcodeReleaseUrl), {
    githubUrl: `${GITHUB_BASE}/tag/v0.2.0`,
    gitcodeUrl: `${GITCODE_BASE}/tag/v0.2.0`,
  });
});
