import assert from "node:assert/strict";
import test from "node:test";
import type { AgentVerifiedWebSource } from "./agentStreamLogic.ts";
import {
  classifyWebDomainQuality,
  extractCitedSourceIds,
  isLowSignalContentFarmDomain,
  selectDisplayWebSources,
} from "./sourceLedgerFilter.ts";

function buildHost(...labels: string[]): string {
  return labels.join(".");
}

function buildUrl(host: string, suffixPath: string): string {
  return `https://${host}${suffixPath}`;
}

test("sourceLedgerFilter — domain quality classification & content-farm detection", () => {
  const wenku = buildHost("wenku", "baidu", "com");
  const jingyan = buildHost("jingyan", "baidu", "com");
  const sohu = buildHost("www", "sohu", "com");
  const csdn = buildHost("blog", "csdn", "net");
  const baike = buildHost("baike", "baidu", "com");
  const nasa = buildHost("nisar", "jpl", "nasa", "gov");
  const asf = buildHost("asf", "alaska", "edu");
  const gdal = buildHost("gdal", "org");

  assert.equal(classifyWebDomainQuality(wenku), "low_signal_spam");
  assert.equal(classifyWebDomainQuality(buildUrl(jingyan, "/article/123")), "low_signal_spam");
  assert.equal(classifyWebDomainQuality(sohu), "low_signal_spam");
  assert.equal(isLowSignalContentFarmDomain(wenku), true);

  assert.equal(classifyWebDomainQuality(csdn), "demoted_aggregator");
  assert.equal(classifyWebDomainQuality(baike), "demoted_aggregator");
  assert.equal(isLowSignalContentFarmDomain(csdn), false);

  assert.equal(classifyWebDomainQuality(nasa), "authoritative");
  assert.equal(classifyWebDomainQuality(asf), "authoritative");
  assert.equal(classifyWebDomainQuality(gdal), "authoritative");
});

test("sourceLedgerFilter — extractCitedSourceIds parses single, multi, and range brackets", () => {
  const ids = extractCitedSourceIds(
    "NISAR repeat cycle is 12 days [S1], L/S radar [S3, S7] and [S9、S11], calibration [S14-S16]."
  );
  assert.deepEqual(
    [...ids].sort(),
    ["S1", "S11", "S14", "S15", "S16", "S3", "S7", "S9"]
  );
});

test("sourceLedgerFilter — filters 20 raw unread/spam snippets down to only read or cited sources", () => {
  const spamDomains = [
    buildHost("wenku", "baidu", "com"),
    buildHost("jingyan", "baidu", "com"),
    buildHost("sohu", "com"),
    buildHost("360doc", "com"),
    buildHost("blog", "csdn", "net"),
    buildHost("baike", "baidu", "com"),
  ];

  const twentyRawSources: AgentVerifiedWebSource[] = [];
  for (let i = 1; i <= 20; i++) {
    if (i === 7) {
      const host = buildHost("nisar", "jpl", "nasa", "gov");
      twentyRawSources.push({
        source_id: "S7",
        url: buildUrl(host, "/mission/quick-facts/"),
        domain: host,
        title: "NISAR Quick Facts — NASA JPL",
        provider: "duckduckgo",
        fetched: true,
        cited: false,
      });
    } else if (i === 12) {
      const host = buildHost("asf", "alaska", "edu");
      twentyRawSources.push({
        source_id: "S12",
        url: buildUrl(host, "/datasets/daac/nisar/"),
        domain: host,
        title: "ASF DAAC NISAR Data Guide",
        provider: "duckduckgo",
        fetched: true,
        cited: false,
      });
    } else {
      const dom = spamDomains[i % spamDomains.length]!;
      twentyRawSources.push({
        source_id: `S${i}`,
        url: buildUrl(dom, `/windows-explorer-shortcut-${i}`),
        domain: dom,
        title: `Windows File Explorer Tip #${i}`,
        provider: "duckduckgo",
        fetched: false,
        cited: false,
      });
    }
  }

  const finalAnswer =
    "NISAR 卫星采用 12 天重访周期 [S7]，科学产品由 ASF DAAC 分发（参考 asf.alaska.edu 数据手册）。";
  const filtered = selectDisplayWebSources(twentyRawSources, finalAnswer);

  assert.equal(filtered.length, 2, "20 条原始候选应精确收敛为实际精读/引用的 2 条权威来源");
  assert.deepEqual(
    filtered.map((s) => s.source_id),
    ["S7", "S12"]
  );
  assert.equal(filtered[0]?.cited, true);
  assert.equal(filtered[1]?.cited, true);
});

test("sourceLedgerFilter — fallback caps at <= 3 non-spam relevant sources when zero read/cited", () => {
  const wenku = buildHost("wenku", "baidu", "com");
  const sohu = buildHost("sohu", "com");
  const csdn = buildHost("blog", "csdn", "net");
  const nasa = buildHost("earthdata", "nasa", "gov");
  const esa = buildHost("sentinel", "esa", "int");
  const gdal = buildHost("gdal", "org");
  const asf = buildHost("asf", "alaska", "edu");

  const unreadPool: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: buildUrl(wenku, "/view/111"),
      domain: wenku,
      title: "Sentinel-1 TOPS 教程下载",
      provider: "bing",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S2",
      url: buildUrl(sohu, "/a/222"),
      domain: sohu,
      title: "Windows 资源管理器崩溃修复",
      provider: "bing",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S3",
      url: buildUrl(csdn, "/article/333"),
      domain: csdn,
      title: "Sentinel-1 IW SLC 笔记",
      provider: "bing",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S4",
      url: buildUrl(esa, "/web/sentinel/missions/sentinel-1"),
      domain: esa,
      title: "Sentinel-1 IW TOPS SAR Technical Guide",
      provider: "bing",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S5",
      url: buildUrl(nasa, "/learn/sar/sentinel-1"),
      domain: nasa,
      title: "Sentinel-1 SAR Interferometry Overview",
      provider: "bing",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S6",
      url: buildUrl(asf, "/sentinel-1-slc-burst/"),
      domain: asf,
      title: "Sentinel-1 SLC Burst Subswath Guide",
      provider: "bing",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S7",
      url: buildUrl(gdal, "/drivers/raster/sentinel1.html"),
      domain: gdal,
      title: "GDAL Sentinel-1 SAFE Driver",
      provider: "bing",
      fetched: false,
      cited: false,
    },
  ];

  const fallback = selectDisplayWebSources(
    unreadPool,
    "Sentinel-1 IW SLC TOPS burst interferometry requires precise orbit files."
  );
  assert.ok(fallback.length <= 3, "无显式已读/引用时兜底最多展示 3 条");
  assert.equal(fallback.length, 3);
  assert.equal(
    fallback.some((s) => isLowSignalContentFarmDomain(s.domain)),
    false,
    "低质内容农场绝不能进入兜底来源列表"
  );
  assert.equal(
    fallback.some((s) => s.source_id === "S3"),
    false,
    "存在权威技术文档时聚合博客应自动退让"
  );
});

test("sourceLedgerFilter — full URL citation keeps ONLY its exact page (not 4/4 same-host pages) while standalone bare domain still matches", () => {
  const earthdata = buildHost("earthdata", "nasa", "gov");
  const gacosHost = buildHost("www", "gacos", "net");
  const gacosBare = buildHost("gacos", "net");

  const pool: AgentVerifiedWebSource[] = [1, 2, 3, 4].map((idx) => ({
    source_id: `S${idx}`,
    url: buildUrl(earthdata, `/page-${idx}`),
    domain: earthdata,
    title: `Earthdata NISAR Page ${idx}`,
    provider: "tavily",
    fetched: false,
    cited: false,
  }));
  pool.push({
    source_id: "S5",
    url: buildUrl(gacosHost, "/data/"),
    domain: gacosHost,
    title: "GACOS Tropospheric Delay Correction",
    provider: "tavily",
    fetched: false,
    cited: false,
  });

  const page1Url = buildUrl(earthdata, "/page-1");
  const answerWithFullUrlAndBareDomain = `NISAR sensor parameters are documented at ${page1Url}, while tropospheric delay maps can be obtained from ${gacosBare}.`;
  const selected = selectDisplayWebSources(pool, answerWithFullUrlAndBareDomain);

  assert.deepEqual(
    selected.map((s) => s.source_id),
    ["S1", "S5"],
    "引用单个完整 URL 时只应命中该精确 URL，不能连带标记同域其余 3 条未读结果；独立裸域名仍应正常命中"
  );
  assert.equal(selected[0]?.cited, true);
  assert.equal(selected[1]?.cited, true);

  // Markdown link target (even when anchor text names the host) also keeps ONLY S1
  const answerWithMarkdownLink = `详见 [${earthdata}](${page1Url}/) 官方技术说明。`;
  const mdSelected = selectDisplayWebSources(pool, answerWithMarkdownLink);
  assert.deepEqual(
    mdSelected.map((s) => s.source_id),
    ["S1"],
    "Markdown 链接指向具体页面时也只能命中该具体页面"
  );
  assert.equal(mdSelected[0]?.cited, true);
});

test("sourceLedgerFilter — adjacent Chinese prose before bare domain and URL matches cleanly without false citations", () => {
  const earthdata = buildHost("earthdata", "nasa", "gov");
  const gacosHost = buildHost("www", "gacos", "net");
  const asf = buildHost("asf", "alaska", "edu");
  const earthdataPageUrl = buildUrl(earthdata, "/page");

  const pool: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: earthdataPageUrl,
      domain: earthdata,
      title: "Earthdata Page",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S2",
      url: buildUrl(gacosHost, "/data/"),
      domain: gacosHost,
      title: "GACOS Delay Maps",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S3",
      url: buildUrl(asf, "/nisar/"),
      domain: asf,
      title: "ASF Unread Entry",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
  ];

  const bareCjk = selectDisplayWebSources(pool, "详见earthdata.nasa.gov");
  assert.deepEqual(
    bareCjk.map((s) => s.source_id),
    ["S1"]
  );
  assert.equal(bareCjk[0]?.cited, true);

  const combinedCjk = selectDisplayWebSources(
    pool,
    "参考：gacos.net、详见earthdata.nasa.gov/page"
  );
  assert.deepEqual(
    combinedCjk.map((s) => s.source_id),
    ["S1", "S2"]
  );
  assert.equal(combinedCjk.every((s) => s.cited), true);

  const poolWithSibling = [
    ...pool,
    {
      source_id: "S4",
      url: buildUrl(earthdata, "/page-2"),
      domain: earthdata,
      title: "Earthdata Sibling Page",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
  ];
  const fullUrlAdjacentCjk = selectDisplayWebSources(
    poolWithSibling,
    `参考：gacos.net、详见${earthdataPageUrl}。`
  );
  assert.deepEqual(
    fullUrlAdjacentCjk.map((s) => s.source_id),
    ["S1", "S2"]
  );
  assert.equal(fullUrlAdjacentCjk.every((s) => s.cited), true);
});

test("sourceLedgerFilter — non-ASCII Unicode URL paths and queryless citations never falsely mark parent or query-bearing sources as cited", () => {
  const exampleHost = buildHost("example", "org");
  const asf = buildHost("asf", "alaska", "edu");
  const parentDatasetUrl = buildUrl(exampleHost, "/dataset");
  const unicodeTerrainUrl = buildUrl(exampleHost, "/dataset/地形");
  const encodedTerrainUrl = buildUrl(exampleHost, "/dataset/%E5%9C%B0%E5%BD%A2");
  const queryDatasetUrl = buildUrl(exampleHost, "/dataset?id=123");
  const queryDatasetWithUtmUrl = buildUrl(exampleHost, "/dataset?id=123&utm_source=feed");

  // Issue A: citing `/dataset/地形` MUST NOT mark `/dataset` as cited
  const parentAndAnchor: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: parentDatasetUrl,
      domain: exampleHost,
      title: "Parent Dataset",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S2",
      url: buildUrl(asf, "/sar"),
      domain: asf,
      title: "Fetched Anchor",
      provider: "web_fetch",
      fetched: true,
      cited: false,
    },
  ];

  for (const answer of [
    `详见 ${unicodeTerrainUrl} 数据集说明。`,
    `详见 [地形数据](${unicodeTerrainUrl}) 与 [${exampleHost}](${unicodeTerrainUrl})。`,
  ]) {
    const selected = selectDisplayWebSources(parentAndAnchor, answer);
    assert.deepEqual(
      selected.map((s) => s.source_id),
      ["S2"],
      `citing /dataset/地形 must not mark /dataset as cited: ${answer}`
    );
    assert.equal(selected[0]?.cited, false);
  }

  const soleParentOnly = selectDisplayWebSources(
    [parentAndAnchor[0]!],
    `详见 ${unicodeTerrainUrl}。`
  );
  assert.equal(
    soleParentOnly.every((s) => !s.cited),
    true,
    "parent /dataset must never be marked cited=true when answer cites /dataset/地形"
  );

  // Positive check: citing `/dataset/地形` matches percent-encoded `/dataset/%E5%9C%B0%E5%BD%A2`
  const encodedUnicodeSource: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: encodedTerrainUrl,
      domain: exampleHost,
      title: "Terrain Dataset",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
  ];
  const matchedUnicode = selectDisplayWebSources(
    encodedUnicodeSource,
    `详见 ${unicodeTerrainUrl}。`
  );
  assert.deepEqual(
    matchedUnicode.map((s) => s.source_id),
    ["S1"]
  );
  assert.equal(matchedUnicode[0]?.cited, true);

  // Issue B: citing `/dataset` MUST NOT mark `/dataset?id=123` as cited
  const queryAndAnchor: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: queryDatasetUrl,
      domain: exampleHost,
      title: "Dataset 123",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    parentAndAnchor[1]!,
  ];

  const queryMismatch = selectDisplayWebSources(
    queryAndAnchor,
    `参见 ${parentDatasetUrl} 与 [数据集](${parentDatasetUrl})。`
  );
  assert.deepEqual(
    queryMismatch.map((s) => s.source_id),
    ["S2"],
    "query-bearing /dataset?id=123 must NOT be marked cited when answer cites queryless /dataset"
  );

  const soleQueryOnly = selectDisplayWebSources(
    [queryAndAnchor[0]!],
    `参见 ${parentDatasetUrl}。`
  );
  assert.equal(
    soleQueryOnly.every((s) => !s.cited),
    true,
    "query-bearing /dataset?id=123 must never be marked cited=true when answer cites /dataset"
  );

  // Exact query match (and benign utm_source stripping) still marks `?id=123` as cited
  const exactQueryMatch = selectDisplayWebSources(
    [queryAndAnchor[0]!],
    `参见 ${queryDatasetWithUtmUrl}。`
  );
  assert.deepEqual(
    exactQueryMatch.map((s) => s.source_id),
    ["S1"]
  );
  assert.equal(exactQueryMatch[0]?.cited, true);
});

test("sourceLedgerFilter — geospatial comma bbox, balanced parens, and utm_zone never falsely cite truncated or sibling sources", () => {
  const stacHost = buildHost("stac", "example");
  const geoHost = buildHost("geo", "example");

  const bboxTruncatedUrl = buildUrl(stacHost, "/search?bbox=10");
  const bboxFullUrl = buildUrl(stacHost, "/search?bbox=10,20,30,40");
  const wktTruncatedUrl = buildUrl(stacHost, "/wfs?cql=INTERSECTS(geom");
  const wktFullUrl = buildUrl(
    stacHost,
    "/wfs?cql=INTERSECTS(geom,POLYGON((10%2020,30%2040,50%2060,10%2020)))"
  );

  const stacPool: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: bboxTruncatedUrl,
      domain: stacHost,
      title: "Truncated BBox",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S2",
      url: bboxFullUrl,
      domain: stacHost,
      title: "Full STAC BBox",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S3",
      url: wktTruncatedUrl,
      domain: stacHost,
      title: "Truncated WKT",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S4",
      url: wktFullUrl,
      domain: stacHost,
      title: "Full WKT Filter",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
  ];

  for (const answer of [
    `See [STAC](${bboxFullUrl}) for the catalog query.`,
    `Query ${bboxFullUrl}, or inspect (${bboxFullUrl}); details follow.`,
  ]) {
    const selected = selectDisplayWebSources(stacPool, answer);
    assert.deepEqual(
      selected.map((s) => s.source_id),
      ["S2"],
      `comma-separated bbox URL must match ONLY ?bbox=10,20,30,40 and NEVER ?bbox=10: ${answer}`
    );
    assert.equal(selected[0]?.cited, true);
  }

  for (const wktAnswer of [
    `Filter via [WKT](${wktFullUrl}).`,
    `Filter via (${wktFullUrl}), then clip.`,
  ]) {
    const selected = selectDisplayWebSources(stacPool, wktAnswer);
    assert.deepEqual(
      selected.map((s) => s.source_id),
      ["S4"],
      `balanced parentheses URL must match ONLY full WKT filter: ${wktAnswer}`
    );
    assert.equal(selected[0]?.cited, true);
  }

  // Geospatial `utm_zone` MUST NEVER be stripped as an ad-tracking parameter
  const utmZone33Url = buildUrl(geoHost, "/tile?utm_zone=33");
  const utmZone32Url = buildUrl(geoHost, "/tile?utm_zone=32");
  const utmZone32TrackedUrl = buildUrl(
    geoHost,
    "/tile?utm_zone=32&utm_source=newsletter&utm_medium=email&mc_cid=c1&fbclid=f1"
  );

  const geoPool: AgentVerifiedWebSource[] = [
    {
      source_id: "S1",
      url: utmZone33Url,
      domain: geoHost,
      title: "UTM Zone 33 Tile",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
    {
      source_id: "S2",
      url: utmZone32Url,
      domain: geoHost,
      title: "UTM Zone 32 Tile",
      provider: "tavily",
      fetched: false,
      cited: false,
    },
  ];

  for (const utmAnswer of [
    `Tile endpoint: ${utmZone32Url}.`,
    `Tile endpoint: [UTM 32](${utmZone32Url}).`,
    `Tile endpoint with campaign tag: ${utmZone32TrackedUrl}.`,
  ]) {
    const selected = selectDisplayWebSources(geoPool, utmAnswer);
    assert.deepEqual(
      selected.map((s) => s.source_id),
      ["S2"],
      `utm_zone=32 must match ONLY S2 (?utm_zone=32) and NEVER cite S1 (?utm_zone=33): ${utmAnswer}`
    );
    assert.equal(selected[0]?.cited, true);
  }

  // Even when ONLY ?utm_zone=33 exists in the pool, citing ?utm_zone=32 must NEVER mark ?utm_zone=33 cited
  const soleZone33 = selectDisplayWebSources([geoPool[0]!], `See ${utmZone32Url}.`);
  assert.equal(
    soleZone33.every((s) => !s.cited),
    true,
    "?utm_zone=33 must never be marked cited=true when answer cites ?utm_zone=32"
  );
});
