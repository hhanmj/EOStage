import type { Locale } from "../i18n/types.ts";

export const WORKBENCH_LOCALE_TEXT: Record<
  Locale,
  {
    modes: {
      search: string;
      demConvert: string;
      burstSafe: string;
      gee: string;
    };
    sourceDelivery: {
      title: string;
      s2CdseLabel: string;
      s2CdseSub: string;
      s2CogSub: string;
      s2GeeLabel: string;
      s2GeeSub: string;
      s2L1cCdseLabel: string;
      s2L1cCdseSub: string;
      s2L1cGeeSub: string;
      l89MpcSub: string;
      l89UsgsLabel: string;
      l89UsgsSub: string;
      l89GeeLabel: string;
      l89GeeSub: string;
      demAwsSub: string;
      demOtSub: string;
      demGeeLabel: string;
      demGeeSub: string;
    };
    demTable: {
      datumEgm2008: string;
      datumEgm96: string;
      datumEgm2008Bare: string;
      datumEgm96Bare: string;
      datumEgm96Surface: string;
      datumWgs84Ellipsoid: string;
      channelAws: string;
      channelOt: string;
      channelFabdem: string;
      channelGem15: string;
      channelAsf: string;
      channelEarthdata: string;
      sourceDatumLabel: string;
      geoidModelLabel: string;
      channelLabel: string;
      autoConvertHint: string;
      estimatedTilesCount: string;
      bindAoiFirst: string;
      calculating: string;
      previewPlanBtn: string;
      boundsPrefix: string;
      datumPlanPrefix: string;
      mosaicArtifactPrefix: string;
    };
    sar: {
      processingLevel: string;
      s2L2aTitle: string;
      s2L1cTitle: string;
      s1RetiredHint: string;
      s1RecentSwitchHint: string;
      nisarLevelTitle: string;
      onlyLBandNote: string;
      releaseTierTitle: string;
      validatedTitle: string;
      provisionalTitle: string;
      sBandLevelsNote: string;
      nisarSBandConnected: string;
      nisarLBandConnected: string;
      nisarLBandRslcOnly: string;
      polLabel: string;
      polClearDefault: string;
      iwDualPolHint: string;
      includeVvVhBtn: string;
      subsetBtnLabel: string;
      subsetTooltipReady: string;
      subsetTooltipEmpty: string;
      completeDownloadBtn: string;
      capTruncatedNotice: string;
    };
    orbitMode: {
      modeLabel: string;
      byAoiBtn: string;
      localFolderBtn: string;
      localInputPlaceholder: string;
      pickScriptTitle: string;
      pickScriptFilter: string;
      pickScriptBtnTitle: string;
      scriptBtn: string;
      localScanDesc: string;
      aoiQueryDesc: string;
      batchCandidateCount: string;
      orbitActionHint: string;
      matchSourceLabel: string;
      localSlcFolderOpt: string;
      currentResultsOpt: string;
      localSlcDirectoryLabel: string;
      localSlcPlaceholder: string;
    };
    convMode: {
      datumFallbackNote: string;
      formatSupportNote: string;
      sourceDatumLabel: string;
      activeDatumPrefix: string;
      autoOption: string;
      egm2008Option: string;
      egm96Option: string;
      ellipsoidOption: string;
      targetFormatLabel: string;
      formatSarscapeTitle: string;
      formatSarscapeSub: string;
      formatTifTitle: string;
      formatTifSub: string;
      outputDirLabel: string;
      outputDirPlaceholder: string;
      pickDirTitle: string;
      resultHeading: string;
      previewHeading: string;
      identifying: string;
      previewBtn: string;
      writtenBadge: string;
      readyBadge: string;
      datumConversionPrefix: string;
      builtinGeoidNote: string;
      ellipsoidTifPrefix: string;
    };
    gacos: {
      bindAoiNotice: string;
      spanPrefix: string;
      spanTooLarge: string;
      spanTooSmall: string;
      spanValid: string;
      datesHeading: string;
      batchCapBadge: string;
      pickDateAria: string;
      addDateBtn: string;
      pathAria: string;
      pathPlaceholder: string;
      pickSlcDirTitle: string;
      dirBtnTitle: string;
      dirBtn: string;
      pickScriptFilter: string;
      pickScriptTitle: string;
      scriptBtn: string;
      scanFailed: string;
      noYmdFound: string;
      extractedDatesToast: string;
      scanningBtn: string;
      extractDatesBtn: string;
      textareaAria: string;
      textareaPlaceholder: string;
      invalidDateFmt: string;
      validDatesSummary: string;
      splitBatchesNote: string;
      autoSplitNote: string;
      utcHourLabel: string;
      utcHourAria: string;
      utcHourUnit: string;
      utcMinLabel: string;
      utcMinAria: string;
      utcMinUnit: string;
      formatLabel: string;
      formatAria: string;
      asyncEmailNotice: string;
      batchPreviewHeading: string;
      syncSubmitLabel: string;
      footerCountLabel: string;
      importFromResultsBtn: string;
      importFromResultsCheckedHint: string;
      zeroBatchBadge: string;
      emptyPreviewTitle: string;
      emptyPreviewDesc: string;
    };
    xyz: {
      sourcePickerHint: string;
      sourcePickerAria: string;
      customLabel: string;
      customUrlLabel: string;
      customUrlPlaceholder: string;
      placeholderHelp: string;
      ovitalImportToggle: string;
      ovitalImportClose: string;
      ovitalImportPlaceholder: string;
      ovitalImportApply: string;
      ovitalImportSuccess: string;
      ovitalDetectedBadge: string;
      ovitalConvertApplyBtn: string;
      gibsDateLabel: string;
      gibsDatePlaceholder: string;
      gibsDateHint: string;
      customHeadersLabel: string;
      customHeadersPlaceholder: string;
      customHeadersHint: string;
      crsLabel: string;
      crsAuto: string;
      crsWgs84: string;
      crsGcj02: string;
      crsAria: string;
      zoomHeading: string;
      selectedPrefix: string;
      noneSelected: string;
      zoomUnsupportedTooltip: string;
      clearBtn: string;
      zoomCappedTooltip: string;
      estimateHeading: string;
      zoomCount: string;
      selectAoiFirst: string;
      selectZoomFirst: string;
      tileCountCumulative: string;
      tileCountSingle: string;
      perPeriodCap: string;
      gridSizeLabel: string;
      estTrafficLabel: string;
      estFileSizeLabel: string;
      estMemoryLabel: string;
      streamingMemValue: string;
      bigTiffNote: string;
      bigTiffDetail: string;
      bigTiffDetailAria: string;
      cogStagingSuffix: string;
      compactHeaderTitle: string;
      builtinSummarySubtitle: string;
      limitExceededErr: string;
      gridSplitSuggestNotice: string;
      jpegLimitErr: string;
      waybackPeriodRequiredErr: string;
      invalidCustomHeadersErr: string;
      zoomRangeExceededErr: string;
      emptyZoomSelectionErr: string;
      zoomSupportNote: string;
      exportFormatTitle: string;
      exportFormatLabel: string;
      exportFormatAria: string;
      stitchToggleTitle: string;
      stitchToggleDesc: string;
      gridSplitLabel: string;
      gridSplitAria: string;
      gridSplitOff: string;
      gridSplit16k: string;
      gridSplit32k: string;
      polygonClipSavings: string;
      clipToAoiTitle: string;
      clipToAoiDesc: string;
      rateLimitLabel: string;
      rateLimitAria: string;
      rateLimitUnlimited: string;
      rateLimitBalanced: string;
      rateLimitPolite: string;
      resumeTitle: string;
      resumeDesc: string;
      compressionTitle: string;
      compressionLabel: string;
      compressionAria: string;
      buildOverviewsLabel: string;
      outputCrsLabel: string;
      outputCrsAria: string;
      outputCrs3857: string;
      outputCrs4326: string;
      outputCrs4490: string;
      outputCrsAutoUtm: string;
      overlaySourceLabel: string;
      overlaySourceAria: string;
      overlayNone: string;
      overlayTiandituCia: string;
      overlayTiandituCva: string;
      overlayGaodeLabels: string;
      overlayEsriLabels: string;
      overlayCartoLabels: string;
      overlayDatumMismatchHint: string;
      downloadPeriodsBtn: string;
      downloadMosaicBtn: string;
    };
    geeInline: {
      allCatalogOption: string;
      themeCatalogOption: string;
      customAssetSuffix: string;
      publicCatalogHeading: string;
      selectAssetAria: string;
      customAssetLabel: string;
      customAssetPlaceholder: string;
      customAssetNote: string;
      allCatalogSummarySuffix: string;
      defaultBandsOption: string;
      maxCloudLabel: string;
      polarizationLabel: string;
      polarizationAria: string;
      temporalReducerLabel: string;
      temporalReducerAria: string;
      staticAssetNote: string;
      targetBandLabel: string;
      targetBandAria: string;
      openGeeWorkbenchBtn: string;
      polAll: string;
      polVv: string;
      polVh: string;
      polHh: string;
      polHv: string;
      reducerMedian: string;
      reducerMean: string;
      reducerMax: string;
      reducerMin: string;
      cloudOpt10: string;
      cloudOpt20: string;
      cloudOpt30: string;
      cloudOpt50: string;
      cloudOpt80: string;
      cloudOpt100: string;
    };
    resultsExtra: {
      showPreviewTitle: string;
      hidePreviewTitle: string;
      mapPreviewBadge: string;
      mapPreviewHiddenBadge: string;
      clearPreviewsAria: string;
      clearResultsAria: string;
      clearBtn: string;
      listLoadFailedTitle: string;
      listLoadFailedDesc: string;
      searchingTitle: string;
      searchIncompleteTitle: string;
      searchIncompleteFallback: string;
      retryBtn: string;
      noMatchTitle: string;
      noMatchDesc: string;
      resetFilterBtn: string;
      emptyLocatedAoi: string;
      emptySelectedAoi: string;
      emptySearchTitle: string;
      emptySearchWithAoiDesc: string;
      emptySearchNoAoiDesc: string;
      xyzDirectTitle: string;
      xyzDirectDesc: string;
      xyzDirectNoAoiDesc: string;
      startSearchBtn: string;
      drawAoiBtn: string;
    };
    bottomSummary: {
      localSlcFolder: string;
      chooseLocalSlc: string;
      restrictedAoi: string;
      customAoiName: string;
      globalOrView: string;
      gacosSummary: string;
      approxDemTiles: string;
      elapsedSeconds: string;
      cancelling: string;
      abort: string;
      deriveRegisteredNote: string;
      enmapSearchOnlyNotice: string;
    };
    categoryBadge: {
      sar: string;
      orbit: string;
      convert: string;
      atmo: string;
      geodesy: string;
      thematic: string;
      optical: string;
      aux: string;
    };
    topicOptions: {
      productVersionLabel: string;
      productVersionAria: string;
      wcV200: string;
      wcV100: string;
      waterLayerLabel: string;
      waterLayerAria: string;
      jrcOccurrence: string;
      jrcExtent: string;
      jrcSeasonality: string;
      jrcChange: string;
      alosBandLabel: string;
      alosBandAria: string;
      alosHh: string;
      alosHv: string;
      alosMask: string;
      modisBandLabel: string;
      modisBandAria: string;
      modisNdvi: string;
      modisEvi: string;
      modisQa: string;
      s5pLabel: string;
      s5pAria: string;
      s5pNo2: string;
      s5pCh4: string;
      s5pSo2: string;
      s5pCo: string;
      s5pO3: string;
      s5pAer: string;
      operaLabel: string;
      operaAria: string;
      operaDisp: string;
      operaCslc: string;
      operaRtc: string;
      licsarProductLabel: string;
      licsarProductAria: string;
      licsarCoherence: string;
      licsarUnwrapped: string;
      licsarWrapped: string;
      licsarDem: string;
      licsarAll: string;
      era5Label: string;
      era5Aria: string;
      era5HourlyInsar: string;
      era5HourlyFull: string;
      era5Daily: string;
      eqLabel: string;
      eqAria: string;
      eqMw3: string;
      eqMw45: string;
      eqMw55: string;
      eqMw65: string;
      igsLabel: string;
      igsAria: string;
      igsCod: string;
      igsIgs: string;
      igsJpl: string;
      nisarOeLabel: string;
      nisarOeAria: string;
      nisarOeAll: string;
      nisarOePoe: string;
      nisarOeMoe: string;
      nisarOeNoe: string;
      nisarOeFoe: string;
      nisarOeHint: string;
      podLabel: string;
      podAria: string;
      podAll: string;
      podHint: string;
      bmLabel: string;
      bmAria: string;
      bmA3: string;
      bmA4: string;
      bmA2: string;
      emitLabel: string;
      emitAria: string;
      emitL2a: string;
      emitL2b: string;
      ecoLabel: string;
      ecoAria: string;
      ecoLst: string;
      ecoEmis: string;
      ecoEt: string;
      swotSubproductLabel: string;
      swotSubproductAria: string;
      swotAll: string;
      swotLakeSp: string;
      swotRiverSp: string;
      swotRaster: string;
      swotSubtypeLabel: string;
      swotSubtypeAria: string;
      swotSubtypeAll: string;
      swotLakeObs: string;
      swotLakePrior: string;
      swotLakeUnassigned: string;
      swotRiverReach: string;
      swotRiverNode: string;
      swotRaster100m: string;
      swotRaster250m: string;
      swotContinentLabel: string;
      swotContinentAria: string;
      swotContinentAll: string;
      swotContinentAs: string;
      swotContinentEu: string;
      swotContinentNa: string;
      swotContinentSa: string;
      swotContinentAf: string;
      swotContinentAu: string;
      swotContinentSi: string;
      swotContinentGr: string;
      swotContinentAr: string;
      swotCycleLabel: string;
      swotCyclePlaceholder: string;
      swotPassLabel: string;
      swotPassPlaceholder: string;
      enmapNotePrefix: string;
      enmapNoteSuffix: string;
      s1GrdLabel: string;
      s1GrdAria: string;
      s1GrdVv: string;
      s1GrdVh: string;
      s1GrdHh: string;
      s1GrdHv: string;
      noaaLabel: string;
      noaaAria: string;
      noaaGfs: string;
      noaaGoes19: string;
      noaaGoes18: string;
      overtureLabel: string;
      overtureAria: string;
      ovBuildings: string;
      ovTransport: string;
      ovPlaces: string;
      ovDivisions: string;
      ovAddresses: string;
      ovBase: string;
      jrcRecurrence: string;
      jrcTransitions: string;
      alosLinci: string;
      igsEsa: string;
      era5ModeSingle: string;
      era5ModeRange: string;
      era5ObsDate: string;
      era5UtcHourLabel: string;
      era5DailyHourHint: string;
      singleObsDate: string;
      globalNoAoiHint: string;
      yearRangeStart: string;
      yearRangeEnd: string;
      trackLabel: string;
      trackPlaceholder: string;
      frameLabel: string;
      framePlaceholder: string;
      eqMinMagLabel: string;
      eqMaxMagLabel: string;
      eqMaxDepthLabel: string;
      optionalPlaceholder: string;
      declassLabel: string;
      declassAria: string;
      declassAll: string;
      declassCorona2: string;
      declassIi: string;
      declassIii: string;
      declassDownloadableOnly: string;
      declassOrderNote: string;
      declassDateWarning: string;
      declassResetDates: string;
      bhoonidhiOrbitLabel: string;
      bhoonidhiPolLabel: string;
      bhoonidhiLookLabel: string;
      bhoonidhiPlatformLabel: string;
      bhoonidhiSensorLabel: string;
      bhoonidhiAll: string;
      bhoonidhiEos04Note: string;
      bhoonidhiSmNote: string;
      bhoonidhiIrs1aNote: string;
      bhoonidhiIrs1aDateWarning: string;
      bhoonidhiIrs1aResetDates: string;
      operaRtcLayerLabel: string;
      operaRtcLayerAria: string;
      operaRtcOrbitLabel: string;
      operaRtcAll: string;
      operaRtcBurstPlaceholder: string;
      operaRtcStaticDateHint: string;
      operaRtcNote: string;
      operaRtcLayerNames: {
        VV: string;
        VH: string;
        HH: string;
        HV: string;
        MASK: string;
        STATIC_LOCAL_INCIDENCE: string;
        STATIC_INCIDENCE: string;
        STATIC_MASK: string;
        STATIC_NLK: string;
        STATIC_ANF_SIGMA0: string;
        STATIC_ANF_BETA0: string;
      };
      mpcS1RtcPolLabel: string;
      mpcS1RtcPolAria: string;
      mpcS1RtcOrbitLabel: string;
      mpcS1RtcPlatformLabel: string;
      mpcS1RtcPlatformAria: string;
      mpcS1RtcAll: string;
      mpcS1RtcNote: string;
      mpcS1RtcPolNames: {
        VV: string;
        VH: string;
        HH: string;
        HV: string;
      };
      gemFaultSlipTypeLabel: string;
      gemFaultSlipTypeAria: string;
      gemFaultMinRateLabel: string;
      gemFaultMinRatePlaceholder: string;
      gemFaultQueryLabel: string;
      gemFaultQueryPlaceholder: string;
      gemFaultAll: string;
      gemFaultReverse: string;
      gemFaultNormal: string;
      gemFaultStrikeSlip: string;
      gemFaultSubduction: string;
      gemFaultSpreading: string;
      gemFaultNote: string;
    };
  }
> = {
  "zh-CN": {
    modes: {
      search: "数据检索",
      demConvert: "DEM 转换",
      burstSafe: "Burst 重构 .SAFE",
      gee: "GEE 云端计算与制图",
    },
    sourceDelivery: {
      title: "数据来源与格式",
      s2CdseLabel: "ESA CDSE (官方原始 SAFE 包)",
      s2CdseSub: "欧空局官方原档 · 适于几何校正与科研 · 需 CDSE 账号",
      s2CogSub: "微软行星计算机与 AWS Earth Search 云优化单波段 COG · 免账号",
      s2GeeLabel: "Google Earth Engine (裁剪 GeoTIFF)",
      s2GeeSub: "云原生按 AOI 裁剪 · COPERNICUS/S2_SR_HARMONIZED",
      s2L1cCdseLabel: "ESA CDSE (官方原始 SAFE 包)",
      s2L1cCdseSub: "欧空局官方公开目录检索 · 下载需 CDSE 账号",
      s2L1cGeeSub: "云原生按 AOI 裁剪 · COPERNICUS/S2_HARMONIZED",
      l89MpcSub: "微软行星计算机单波段 COG 展开集 · 免账号",
      l89UsgsLabel: "USGS M2M (官方原始 .tar)",
      l89UsgsSub: "公开目录统一检索 · 下载交付 USGS 官方完整 .tar（需 USGS 账号）",
      l89GeeLabel: "Google Earth Engine (裁剪 GeoTIFF)",
      l89GeeSub: "云端按 AOI 裁剪地表反射率 · LANDSAT/LC09/C02/T1_L2",
      demAwsSub: "亚马逊公开数据 GLO-30 原始瓦片 · 免账号",
      demOtSub: "按范围聚合 GeoTIFF · 需 API Key",
      demGeeLabel: "Google Earth Engine (高程裁剪)",
      demGeeSub: "云端按 AOI 裁剪高程 · COPERNICUS/DEM/GLO30",
    },
    demTable: {
      datumEgm2008: "EGM2008 正高",
      datumEgm96: "EGM96 正高",
      datumEgm2008Bare: "EGM2008 裸地正高",
      datumEgm96Bare: "EGM96 裸地正高",
      datumEgm96Surface: "EGM96 地表正高",
      datumWgs84Ellipsoid: "WGS84 椭球高",
      channelAws: "AWS 公开桶 · 免账号直连",
      channelOt: "OpenTopography · 需 API Key",
      channelFabdem: "公开 COG（CC BY-NC-SA 4.0 非商用）",
      channelGem15: "Google Cloud 公开 COG（CC BY 4.0 · 不含中国）",
      channelAsf: "ASF Earthdata · 需账号",
      channelEarthdata: "NASA LP DAAC · 需 Earthdata 账号",
      sourceDatumLabel: "原始垂直基准：",
      geoidModelLabel: "水准面模型：",
      channelLabel: "分发通道：",
      autoConvertHint: "下载拼接后自动执行 {geoid} 正高 → WGS84 椭球高转换，并生成 SARscape 标准 (_dem + .hdr + .sml) 与椭球高 GeoTIFF。",
      estimatedTilesCount: "预计覆盖 {count} 块 1°×1° 瓦片",
      bindAoiFirst: "请先在上方绑定研究区 AOI",
      calculating: "计算中…",
      previewPlanBtn: "预览瓦片方案",
      boundsPrefix: "范围：",
      datumPlanPrefix: "基准方案：",
      mosaicArtifactPrefix: "拼接产物：",
    },
    sar: {
      processingLevel: "处理级别 (Processing Level)",
      s2L2aTitle: "L2A 地表反射率",
      s2L1cTitle: "L1C 表观反射率",
      s1RetiredHint: "S1B 已于 2021 年 12 月停止成像，近期时间段建议同时勾选 S1A / S1C / S1D 或保持全不选（默认全选）。",
      s1RecentSwitchHint: "提示：近期轨道多由 S1C / S1D 接替成像，若结果较少可勾选 S1C / S1D 或切换为「近1年」。",
      nisarLevelTitle: "产品级别 (Product Level)",
      onlyLBandNote: " — 该级别仅在 L-Band 提供",
      releaseTierTitle: "发布版本 (Release Tier)",
      validatedTitle: "Validated：NASA / ASF 官方校验通过的正式科学发布版本",
      provisionalTitle: "Provisional：NASA / ASF 早期试运行与定标验证期发布的暂定版本",
      sBandLevelsNote: "S-Band 当前开放 RSLC / GSLC / GCOV / GUNW / GOFF / RIFG / RUNW / ROFF 8 级官方产品；SME2（土壤湿度）仅在 L-Band 提供。",
      nisarSBandConnected: "：已连接 ISRO Bhoonidhi 实名检索，支持完整 .h5 下载与基于 HDF5 HTTP Range 的在线 AOI 裁剪。",
      nisarLBandConnected: "：已启用 ASF CMR 检索、完整 .h5 下载与基于 HDF5 HTTP Range 的在线 AOI 裁剪。",
      nisarLBandRslcOnly: "L-Band RSLC 支持 ASF 检索与基于 HDF5 HTTP Range 的在线 AOI 裁剪。",
      polLabel: "极化方式 (Polarization)",
      polClearDefault: "清空 (默认全选)",
      iwDualPolHint: "陆地 IW 场景多为双极化产品 (VV+VH)",
      includeVvVhBtn: "+ 包含 VV+VH",
      subsetBtnLabel: "AOI 裁剪下载",
      subsetTooltipReady: "打开 NISAR AOI 裁剪下载工作区（选择/绘制裁剪区域、Frequency 与极化）",
      subsetTooltipEmpty: "请先勾选至少一景 NISAR 影像以进行 AOI 裁剪下载",
      completeDownloadBtn: "完整产品下载",
      capTruncatedNotice: "当前展示最新 2,000 景（首批 250 景即时呈递，已达单次检索后台加载上限），缩短时间或缩小范围可获取更早影像",
    },
    orbitMode: {
      modeLabel: "轨道获取方式",
      byAoiBtn: "按 AOI/日期主动下载",
      localFolderBtn: "匹配本地影像文件夹轨道",
      localInputPlaceholder: "SLC 目录或 ASF .py 脚本路径",
      pickScriptTitle: "选择 ASF Sentinel-1 下载脚本或清单",
      pickScriptFilter: "ASF 脚本与清单 (*.py;*.metalink;*.meta4;*.txt;*.urls;*.csv;*.geojson;*.json)",
      pickScriptBtnTitle: "选择 ASF 下载脚本或清单文件（.py / .metalink / .txt 等）",
      scriptBtn: "脚本",
      localScanDesc: "自动扫描本地目录或 ASF 下载脚本（.py / .metalink / .txt 等）内 S1A/S1B/S1C/S1D 影像与时刻，批量匹配并补齐缺失的 .EOF 精密轨道。",
      aoiQueryDesc: "支持按当前 AOI 与时间窗主动查询下载精密轨道（也可在 Sentinel-1 检索下载时勾选「精密轨道」自动随附）。",
      batchCandidateCount: "当前批次共 {count} 景候选场景",
      orbitActionHint: "若已在右侧列表勾选场景，优先为已勾选场景下载对应精密轨道（POEORB 优先，未发布时自动回退 RESORB）。",
      matchSourceLabel: "匹配来源",
      localSlcFolderOpt: "本地 SLC 影像目录",
      currentResultsOpt: "当前检索结果",
      localSlcDirectoryLabel: "本地 SLC 目录",
      localSlcPlaceholder: "请选择本地 Sentinel-1 目录",
    },
    convMode: {
      datumFallbackNote: "（文件名未含基准标签，默认按 EGM2008 识别，可手动切换）",
      formatSupportNote: "支持选择本地 .tif / .tiff / .hgt / .dem 高程文件，内置大地水准面差距模型离线计算。",
      sourceDatumLabel: "源 DEM 垂直高程基准",
      activeDatumPrefix: "当前生效：{datum}",
      autoOption: "自动识别 (Copernicus→EGM2008 / SRTM→EGM96)",
      egm2008Option: "EGM2008 正高 (Copernicus DEM 30m/90m)",
      egm96Option: "EGM96 正高 (SRTM / NASADEM / AW3D30)",
      ellipsoidOption: "已是 WGS84 椭球高 (仅导出 SARscape 格式)",
      targetFormatLabel: "目标输出产物格式",
      formatSarscapeTitle: "SARscape + 椭球高 TIF",
      formatSarscapeSub: "生成 _dem/.hdr/.sml 与 _ellipsoid.tif",
      formatTifTitle: "仅 WGS84 椭球高 TIF",
      formatTifSub: "生成标准 GeoTIFF (_ellipsoid.tif)",
      outputDirLabel: "输出目录（留空默认输出至原文件所在目录）",
      outputDirPlaceholder: "默认与输入 DEM 同目录",
      pickDirTitle: "选择高程转换输出目录",
      resultHeading: "高程转换结果",
      previewHeading: "转换方案预览",
      identifying: "识别中…",
      previewBtn: "预览方案",
      writtenBadge: "已落盘",
      readyBadge: "预检就绪",
      datumConversionPrefix: "基准转换：",
      builtinGeoidNote: "（内置 {model} 水准面模型）",
      ellipsoidTifPrefix: "椭球高 TIF：",
    },
    gacos: {
      bindAoiNotice: "请先设定研究区矩形/边界 (GACOS 单次申请经纬度跨度须在 0.05°–10° 之间)",
      spanPrefix: "跨度 {lon}° × {lat}°",
      spanTooLarge: "超出 GACOS 官方单次最大范围限制（经纬度跨度均须 ≤ 10°），请缩小研究区",
      spanTooSmall: "范围过小（经纬度跨度建议 ≥ 0.05° 且 ≤ 10°）",
      spanValid: "符合 GACOS 范围限制 (0.05°–10°)",
      datesHeading: "影像日期列表（8 位 YYYYMMDD）",
      batchCapBadge: "单批上限 20 个",
      pickDateAria: "选择要添加的 GACOS 日期",
      addDateBtn: "+ 添加",
      pathAria: "本地 SLC 目录或 ASF 脚本路径",
      pathPlaceholder: "目录或 ASF .py 脚本路径",
      pickSlcDirTitle: "选择包含 SLC 影像的目录",
      dirBtnTitle: "浏览本地 SLC 目录",
      dirBtn: "目录",
      pickScriptFilter: "ASF 脚本与清单 (*.py;*.metalink;*.meta4;*.txt;*.urls;*.csv;*.geojson;*.json)",
      pickScriptTitle: "选择 ASF 下载脚本或清单文件",
      scriptBtn: "脚本",
      scanFailed: "未能扫描该目录下的 SLC 影像日期",
      noYmdFound: "未在该目录中识别出含 8 位日期 (YYYYMMDD) 的 SLC 文件名",
      extractedDatesToast: "已提取 {count} 个影像日期",
      scanningBtn: "识别中...",
      extractDatesBtn: "提取日期",
      textareaAria: "GACOS 8 位 YYYYMMDD 日期列表",
      textareaPlaceholder: "每行输入一个 8 位日期 YYYYMMDD，例如：\n20260501\n20260513",
      invalidDateFmt: "存在无效日期格式：{tokens}（须为 8 位有效公历日期 YYYYMMDD）",
      validDatesSummary: "有效日期 {count} 个（单批上限 20 个；{suffix}）",
      splitBatchesNote: "将自动拆分为 {count} 批提交",
      autoSplitNote: "超出自动按每批 20 个拆分",
      utcHourLabel: "UTC 小时 (00–23)",
      utcHourAria: "UTC 小时",
      utcHourUnit: "{h} 时",
      utcMinLabel: "UTC 分钟 (00–59)",
      utcMinAria: "UTC 分钟",
      utcMinUnit: "{m} 分",
      formatLabel: "GACOS 数据格式",
      formatAria: "GACOS 数据格式",
      asyncEmailNotice: "说明：GACOS 为官方邮件队列异步分发模式，提交后由 GACOS 服务器推送下载链接至配置邮箱，无需预设本地保存目录。",
      batchPreviewHeading: "GACOS 批量申请预览",
      syncSubmitLabel: "GACOS 同步申请",
      footerCountLabel: "GACOS {count} 次申请",
      importFromResultsBtn: "从 {source} 检索结果导入日期（{count} 个日期）",
      importFromResultsCheckedHint: "已优先提取勾选影像",
      zeroBatchBadge: "共 0 批 · 0 个日期",
      emptyPreviewTitle: "当前有效日期为 0 个，尚无待提交的 GACOS 批次",
      emptyPreviewDesc: "请在左侧输入 8 位 YYYYMMDD 日期、扫描本地 SLC 目录/ASF 脚本，或从已有的 Sentinel-1 / Burst 检索结果一键导入。",
    },
    xyz: {
      sourcePickerHint: "图源选择（内置多源 · 含 Wayback 与 NASA 每日真彩）",
      sourcePickerAria: "图源选择",
      customLabel: "自定义图源 · XYZ / TMS 瓦片服务模板",
      customUrlLabel: "自定义 XYZ / TMS 瓦片 URL 模板",
      customUrlPlaceholder: "如 https://mt1.google.com/vt/lyrs=s&x={x}&y={y}&z={z}",
      placeholderHelp: "支持占位符：",
      ovitalImportToggle: "导入奥维 / JSON 模板",
      ovitalImportClose: "收起模板导入",
      ovitalImportPlaceholder: "粘贴奥维自定义图源 JSON 或含 {$x}/{$y}/{$z}/{$q}/{$inv_y} 的模板链接，自动转换占位符、坐标系与请求头",
      ovitalImportApply: "解析并填入",
      ovitalImportSuccess: "已自动识别并填入模板链接与配置",
      ovitalDetectedBadge: "检测到奥维模板占位符，可一键转换为标准模板",
      ovitalConvertApplyBtn: "一键转换",
      gibsDateLabel: "影像日期（可选 · YYYY-MM-DD，留空为最新）",
      gibsDatePlaceholder: "留空默认最新（如 2026-10-15）",
      gibsDateHint: "NASA GIBS 免密钥全球每日真彩色（最高 Z9），留空自动获取最新合成。",
      customHeadersLabel: "自定义 HTTP 请求头（可选 · 每行一条 Key: Value）",
      customHeadersPlaceholder: "Referer: https://example.com/\nAuthorization: Bearer your_token",
      customHeadersHint: "仅发送至自定义图源，绝不转发至第三方注记图层，密钥值不写入本地清单。",
      crsLabel: "图源坐标系与偏移纠偏",
      crsAuto: "自动识别（amap 自动按 GCJ-02 纠偏）",
      crsWgs84: "WGS84 / CGCS2000 国际标准坐标 (无偏移)",
      crsGcj02: "GCJ-02 国测局火星坐标 (自动反算纠偏至 WGS84)",
      crsAria: "图源坐标系",
      zoomHeading: "缩放层级（Z1–Z{maxZoom}，可多选）",
      selectedPrefix: "已选 {zooms}",
      noneSelected: "未选择",
      zoomUnsupportedTooltip: "当前图源最高仅支持 Z{maxZoom}，不可一键选至 Z{presetMax}",
      clearBtn: "清空",
      zoomCappedTooltip: "当前图源原生最高仅支持 Z{maxZoom}（不可下载 Z{z}）",
      estimateHeading: "瓦片体积预估",
      zoomCount: "{count} 个层级",
      selectAoiFirst: "请先在地图或行政区划中选定研究区 AOI，即可实时估算瓦片数与体积。",
      selectZoomFirst: "请至少选择一个缩放层级 (Z1–Z{maxZoom})。",
      tileCountCumulative: "瓦片数 ({count} 期累计)",
      tileCountSingle: "瓦片数",
      perPeriodCap: "{shown} / 单期上限 {cap}",
      gridSizeLabel: "网格 W × H",
      estTrafficLabel: "预计下载流量",
      estFileSizeLabel: "预计输出文件大小",
      estMemoryLabel: "预计峰值内存",
      streamingMemValue: "约 {mem} · 流式写入",
      bigTiffNote: "默认 GeoTIFF 纯 Rust 流式直出（免 Native GIS，上限 500,000 张）{cog}",
      bigTiffDetail: "默认 EPSG:3857 GeoTIFF 采用纯 Rust 流式 BigTIFF 引擎（无需 Native GIS），支持 AOI 多边形/内洞裁剪、Deflate/LZW/JPEG 75 与多级金字塔，单幅上限 500,000 张；PNG/JPG 单图上限 65,536 张；COG/ENVI/非 3857 重投影/GCJ-02 纠偏采用磁盘流式上限 500,000 张（需 Native GIS）；PMTiles/MBTiles 单文件上限 2,000,000 张。",
      bigTiffDetailAria: "查看各格式导出引擎与上限说明",
      cogStagingSuffix: " · COG 暂存优先 SSD",
      compactHeaderTitle: "XYZ 卫星与底图瓦片",
      builtinSummarySubtitle: "{count} 种内置图源（含 Wayback 历史存档）+ 自定义 URL · 多数免账号（天地图需密钥）",
      limitExceededErr: "超出当前导出模式上限：单期共需 {total} 张瓦片，最大允许 {cap} 张，已禁止创建任务。请缩小研究区、降低层级、勾选多边形裁剪，或在 GeoTIFF 中开启「大区域分幅网格 + VRT 索引」，或切换至 PMTiles / MBTiles（上限 2,000,000 张）。",
      gridSplitSuggestNotice: "提示：当前单幅 GeoTIFF 超过 500,000 张瓦片上限，建议在下方开启「大区域分幅网格 + VRT 索引」或切换至 PMTiles / MBTiles（上限 2,000,000 张）。",
      jpegLimitErr: "超出 JPEG 格式单边 65,535 px 极限（当前为 {w} × {h} px），已禁止创建任务。请缩小研究区或改选 GeoTIFF / COG / MBTiles。",
      waybackPeriodRequiredErr: "请先在 Wayback 面板选择一个或多个有效的历史版本期次。",
      invalidCustomHeadersErr: "自定义 HTTP 请求头无效：{error}",
      zoomRangeExceededErr: "当前图源 {source} 仅支持 Z1–Z{maxZoom} 缩放级别，请调整已选层级后重试。",
      emptyZoomSelectionErr: "请至少选择一个缩放级别后再下载。",
      zoomSupportNote: "当前图源支持 Z1–Z{maxZoom}；高于上限的层级已自动禁用。若高倍率局部区域无原生切片，支持范围内的父级高清瓦片会自动回退裁剪补全。",
      exportFormatTitle: "导出栅格格式：{label}",
      exportFormatLabel: "导出栅格 / 归档格式",
      exportFormatAria: "导出栅格格式",
      stitchToggleTitle: "自动无缝拼接为单张带坐标栅格大图",
      stitchToggleDesc: "取消勾选则导出原始散片（上限 200,000 张）。",
      gridSplitLabel: "大区域分幅网格 (Grid Auto-Split + VRT 索引)",
      gridSplitAria: "大区域分幅网格尺寸",
      gridSplitOff: "关闭（单幅 BigTIFF，上限 500,000 张）",
      gridSplit16k: "按 16,384 px 分幅 + VRT 索引（支持超大规模）",
      gridSplit32k: "按 32,768 px 分幅 + VRT 索引（推荐大区域）",
      polygonClipSavings: "已按多边形裁剪省去 {saved} 张（-{pct}%）",
      clipToAoiTitle: "按 AOI 精确多边形轮廓裁剪",
      clipToAoiDesc: "拼接大图时裁去边界外多余像素并设 Alpha 透明通道（JPEG 除外）；打包格式时自动跳过边界外多余瓦片并实时重算上限。",
      rateLimitLabel: "下载速率控制与防封禁策略",
      rateLimitAria: "下载速率控制",
      rateLimitUnlimited: "极速模式（不限速，遇 429 自动退避）",
      rateLimitBalanced: "均衡限速（最高 30 张/秒 · 推荐大区域）",
      rateLimitPolite: "礼貌低速（最高 10 张/秒 · 防封禁）",
      resumeTitle: "单文件流式直写与断点续传",
      resumeDesc: "瓦片边下边写入归档文件、不残留散片；中断后再次启动可自动续下剩余瓦片。",
      compressionTitle: "压缩算法：{label}",
      compressionLabel: "压缩算法",
      compressionAria: "压缩算法",
      buildOverviewsLabel: "构建内嵌多级金字塔 (2x / 4x / 8x / 16x Overviews，加速 GIS 缩放)",
      outputCrsLabel: "导出坐标参考系 (重投影)",
      outputCrsAria: "导出坐标参考系",
      outputCrs3857: "EPSG:3857 · Web 墨卡托 (原始网格免重采样)",
      outputCrs4326: "EPSG:4326 · WGS 84 经纬度坐标",
      outputCrs4490: "EPSG:4490 · CGCS2000 国家大地坐标",
      outputCrsAutoUtm: "自动 UTM 分带 (按研究区中心自动匹配)",
      overlaySourceLabel: "叠加注记图层 (底图+地名路网合成)",
      overlaySourceAria: "叠加注记图层",
      overlayNone: "不叠加 (仅导出纯净底图)",
      overlayTiandituCia: "天地图卫星中文注记 (影像标注 · Z1–Z18)",
      overlayTiandituCva: "天地图矢量中文注记 (电子路网地名 · Z1–Z18)",
      overlayGaodeLabels: "高德透明地名路网注记 (GCJ-02 · Z1–Z18)",
      overlayEsriLabels: "Esri 全球英文行政境界注记 (Z1–Z20)",
      overlayCartoLabels: "Carto 英文浅色极简地名注记 (Z1–Z20)",
      overlayDatumMismatchHint: "提示：高德注记为 GCJ-02 坐标系，与 WGS84 底图直接叠加在中国境内约有数百米偏移。",
      downloadPeriodsBtn: "批量下载 {count} 期历史影像与拼接大图",
      downloadMosaicBtn: "下载配准瓦片与拼接大图",
    },
    geeInline: {
      allCatalogOption: "全部公共遥感目录（默认全选 · {total} 项）",
      themeCatalogOption: "当前专题全部公共数据集（默认全选 · {count} 项）",
      customAssetSuffix: "{id} · 自定义 GEE 资产",
      publicCatalogHeading: "GEE 公共遥感目录 ({shown}/{total})",
      selectAssetAria: "选择 GEE 公共数据集",
      customAssetLabel: "高阶选项：手动填写自有/私有 Asset ID",
      customAssetPlaceholder: "如 COPERNICUS/S2_SR_HARMONIZED 或 projects/...",
      customAssetNote: "默认直接列出全部公共数据集；配置 GEE 云项目凭据后可下载自有 projects/... 资产。",
      allCatalogSummarySuffix: "全部公共遥感目录 (默认全选 · {total} 项) · 按 AOI 在线裁剪",
      defaultBandsOption: "默认推荐波段",
      maxCloudLabel: "最大云量上限",
      polarizationLabel: "极化通道 (Polarization)",
      polarizationAria: "极化通道",
      temporalReducerLabel: "时间聚合统计方法",
      temporalReducerAria: "时间聚合统计方法",
      staticAssetNote: "静态无时相基准数据，已自动隐藏日期与云量过滤，按 AOI 范围检索并裁剪导出。",
      targetBandLabel: "目标波段 / 物理变量",
      targetBandAria: "目标波段或物理变量",
      openGeeWorkbenchBtn: "前往 GEE 云端计算与制图 →",
      polAll: "全部极化 (VV / VH / HH / HV)",
      polVv: "VV 同极化 (Sentinel-1)",
      polVh: "VH 交叉极化 (Sentinel-1)",
      polHh: "HH 同极化 (ALOS PALSAR)",
      polHv: "HV 交叉极化 (ALOS PALSAR)",
      reducerMedian: "中值合成 (Median · 抗异常值)",
      reducerMean: "均值统计 (Mean · 平均状态)",
      reducerMax: "最大值合成 (Max · 峰值极端)",
      reducerMin: "最小值合成 (Min · 谷值基线)",
      cloudOpt10: "<= 10% (极高晴空)",
      cloudOpt20: "<= 20% (少云)",
      cloudOpt30: "<= 30% (推荐默认)",
      cloudOpt50: "<= 50% (适中)",
      cloudOpt80: "<= 80% (宽松)",
      cloudOpt100: "不限制云量 (100%)",
    },
    resultsExtra: {
      showPreviewTitle: "显示地图影像框内快视图",
      hidePreviewTitle: "隐藏地图影像框内快视图",
      mapPreviewBadge: "地图预览 ({count})",
      mapPreviewHiddenBadge: "预览已隐藏 ({count})",
      clearPreviewsAria: "清空全部地图预览图层",
      clearResultsAria: "清空检索结果",
      clearBtn: "清空列表",
      listLoadFailedTitle: "影像列表加载失败",
      listLoadFailedDesc: "当前目录读取未能完成，已设定的研究区和条件均未丢失。",
      searchingTitle: "正在检索…",
      searchIncompleteTitle: "影像检索未能完成",
      searchIncompleteFallback: "与数据源连接中断，已设定的研究区和条件均未丢失。",
      retryBtn: "重试",
      noMatchTitle: "当前条件下未找到匹配影像",
      noMatchDesc: "可尝试放宽云量上限、扩大时间跨度或切换数据源。",
      resetFilterBtn: "重置筛选条件",
      emptyLocatedAoi: "已定位 · {label}",
      emptySelectedAoi: "已选定研究区",
      emptySearchTitle: "尚未开始影像检索",
      emptySearchWithAoiDesc: "确认左侧传感器与时间条件后，即可获取可用影像。",
      emptySearchNoAoiDesc: "先在地图选定研究区并设置传感器与时间，即可获取可用影像。",
      xyzDirectTitle: "瓦片直下模式 · 无需目录检索",
      xyzDirectDesc: "已在左侧选定静态瓦片图源，请设置缩放层级与导出格式，直接点击底部按钮下载并自动拼接。",
      xyzDirectNoAoiDesc: "先在地图选定研究区，再在左侧设置图源、缩放层级与导出格式即可直接下载。",
      startSearchBtn: "开始检索",
      drawAoiBtn: "框选研究区",
    },
    bottomSummary: {
      localSlcFolder: "本地影像目录：{name}",
      chooseLocalSlc: "本地扫描：请选择 Sentinel-1 影像目录",
      restrictedAoi: "已限定：{aoi}",
      customAoiName: "自定义范围",
      globalOrView: "空间范围：全球或当前视图",
      gacosSummary: "{dates} 个日期 · {h}:{m} UTC · {fmt}",
      approxDemTiles: "约 {count} 块瓦片",
      elapsedSeconds: "{label} · 已用时 {sec}s",
      cancelling: "正在中止",
      abort: "中止",
      deriveRegisteredNote: "已配准/地理编码的标准干涉成品，已内含几何配准结果，无需额外下载或等待原始 SLC 精密轨道。",
      enmapSearchOnlyNotice: "DLR EnMAP L2A 仅支持公开目录检索；原始影像归档需前往 https://eoweb.dlr.de 登录下载。",
    },
    categoryBadge: {
      sar: "雷达 SAR",
      orbit: "轨道",
      convert: "高程转换",
      atmo: "大气",
      geodesy: "形变/事件",
      thematic: "专题/瓦片",
      optical: "光学",
      aux: "辅助",
    },
    topicOptions: {
      productVersionLabel: "产品版本选择",
      productVersionAria: "WorldCover 产品版本",
      wcV200: "WorldCover v200 (2021 最新版 · 10m)",
      wcV100: "WorldCover v100 (2020 基准版 · 10m)",
      waterLayerLabel: "水体专题图层 (Asset Layer)",
      waterLayerAria: "JRC 水体专题图层",
      jrcOccurrence: "occurrence · 历史水体出现频率 (0–100%)",
      jrcExtent: "extent · 最大水体覆盖范围掩膜",
      jrcSeasonality: "seasonality · 永久水体与季节性水体分类",
      jrcChange: "change · 水体出现频率多年变化强度",
      alosBandLabel: "极化与掩膜波段",
      alosBandAria: "ALOS PALSAR 极化波段",
      alosHh: "HH · 水平同极化后向散射栅格 (.tif)",
      alosHv: "HV · 交叉极化后向散射栅格 (.tif)",
      alosMask: "mask · 雷达叠掩/阴影/水体几何掩膜 (.tif)",
      modisBandLabel: "植被指数波段",
      modisBandAria: "MODIS 植被指数波段",
      modisNdvi: "250m_16_days_NDVI · 归一化植被指数 (NDVI)",
      modisEvi: "250m_16_days_EVI · 增强型植被指数 (EVI)",
      modisQa: "250m_16_days_VI_Quality · 质量控制掩膜",
      s5pLabel: "大气痕量气体产品 (TROPOMI L2)",
      s5pAria: "Sentinel-5P 气体产品",
      s5pNo2: "NO2 · 二氧化氮对流层柱浓度",
      s5pCh4: "CH4 · 甲烷温室气体干空气混合比",
      s5pSo2: "SO2 · 二氧化硫柱浓度 (火山监测)",
      s5pCo: "CO · 一氧化碳总柱浓度",
      s5pO3: "O3 · 臭氧总柱浓度",
      s5pAer: "AER_AI · 紫外气溶胶指数",
      operaLabel: "OPERA 产品子类型",
      operaAria: "OPERA 产品子类型",
      operaDisp: "OPERA_L3_DISP-S1_V1 · 地表视线向位移时间序列",
      operaCslc: "OPERA_L2_CSLC-S1_V1 · 地理编码配准单视复数影像 (CSLC)",
      operaRtc: "OPERA_L2_RTC-S1_V1 · 地形辐射校正后向散射 (RTC)",
      licsarProductLabel: "产物类型",
      licsarProductAria: "COMET-LiCSAR 产物类型",
      licsarCoherence: "相干图 (.geo.cc.tif · 默认)",
      licsarUnwrapped: "解缠相位 (.geo.unw.tif)",
      licsarWrapped: "滤波缠绕相位 (.geo.diff_pha.tif)",
      licsarDem: "帧级高程 DEM (.geo.hgt.tif)",
      licsarAll: "全部产物 (相干图 / 解缠 / 缠绕相位)",
      era5Label: "重分析变量集 (Variables)",
      era5Aria: "ERA5 重分析变量集",
      era5HourlyInsar: "逐小时对流层与温湿压参数 (InSAR 改正 · 推荐)",
      era5HourlyFull: "全量逐小时气象再分析格网 (温湿压风云降水)",
      era5Daily: "逐日综合统计再分析",
      eqLabel: "最小矩震级阈值 (Mw)",
      eqAria: "最小矩震级阈值",
      eqMw3: "Mw ≥ 3.0 (有感微震与小震)",
      eqMw45: "Mw ≥ 4.5 (中等及以上地震 · 推荐)",
      eqMw55: "Mw ≥ 5.5 (显著形变同震事件)",
      eqMw65: "Mw ≥ 6.5 (强震与大地震)",
      igsLabel: "电离层分析中心 (Analysis Center)",
      igsAria: "电离层分析中心",
      igsCod: "COD · 瑞士伯尔尼大学 CODE 最终解",
      igsIgs: "IGS · 国际 GNSS 服务组织综合解",
      igsJpl: "JPL · NASA 喷气推进实验室解",
      nisarOeLabel: "NISAR 轨道历书等级 (NISAR_OE)",
      nisarOeAria: "NISAR 轨道历书等级",
      nisarOeAll: "ALL · 全部轨道历书 (POE/MOE/NOE/FOE)",
      nisarOePoe: "POE · 精密定轨星历 (Science 最高精度)",
      nisarOeMoe: "MOE · 中精度定轨星历",
      nisarOeNoe: "NOE · 标称实时定轨星历",
      nisarOeFoe: "FOE · 预报定轨星历",
      nisarOeHint: "全球全轨状态向量 (.xml)，无需框选地图范围，按起止日期检索；下载需 NASA Earthdata 账号。",
      podLabel: "哥白尼定轨任务族 (CDSE POD)",
      podAria: "哥白尼精密定轨任务族",
      podAll: "ALL · Sentinel-2 + Sentinel-3 全部精密轨道",
      podHint: "全球全轨精密星历，无需框选地图范围，按起止日期检索；下载需 CDSE 账号。",
      bmLabel: "Black Marble 夜光产品周期 (500m HDF5)",
      bmAria: "Black Marble 夜光产品周期",
      bmA3: "VNP46A3 · 月度无云合成夜光辐射度（推荐）",
      bmA4: "VNP46A4 · 年度无云合成夜光辐射度",
      bmA2: "VNP46A2 · 逐日月光/BRDF 校正夜光（震后停电评估）",
      emitLabel: "EMIT 高光谱科学级别 (60m · 285 波段)",
      emitAria: "EMIT 高光谱科学级别",
      emitL2a: "EMITL2ARFL · L2A 地表反射率与不确定性 (.nc)",
      emitL2b: "EMITL2BMIN · L2B 矿物识别与丰度反演 (.nc)",
      ecoLabel: "ECOSTRESS 热红外与蒸散发图层 (70m COG)",
      ecoAria: "ECOSTRESS 热红外图层",
      ecoLst: "ECO_L2T_LSTE · L2T 地表温度 LST (_LST.tif · 推荐)",
      ecoEmis: "ECO_L2T_LSTE · L2T 宽波段地表发射率 (_EmisWB.tif)",
      ecoEt: "ECO_L3T_JET · L3T JPL 日蒸散发量 (_ETdaily.tif)",
      swotSubproductLabel: "SWOT L2 陆地水文子产品 (Version D)",
      swotSubproductAria: "SWOT L2 子产品类型",
      swotAll: "ALL · 全部水文产品 (LakeSP / RiverSP / Raster)",
      swotLakeSp: "LakeSP · 湖泊水位与库容矢量 (.zip Shapefile)",
      swotRiverSp: "RiverSP · 河道河段与节点矢量 (.zip Shapefile)",
      swotRaster: "Raster · 100m / 250m 水面高程栅格 (.nc NetCDF-4)",
      swotSubtypeLabel: "产品细分 / 分辨率",
      swotSubtypeAria: "SWOT L2 产品细分",
      swotSubtypeAll: "全部细分",
      swotLakeObs: "Obs · 实测独立湖泊多边形",
      swotLakePrior: "Prior · 先验湖泊数据库 (PLD)",
      swotLakeUnassigned: "Unassigned · 未归类水体要素",
      swotRiverReach: "Reach · 河段中心线与坡度流量",
      swotRiverNode: "Node · 200m 间距河道节点",
      swotRaster100m: "100m · 高分辨率水面高程栅格",
      swotRaster250m: "250m · 标准分辨率水面高程栅格",
      swotContinentLabel: "流域大洲分区 (可选)",
      swotContinentAria: "SWOT 流域大洲代码",
      swotContinentAll: "不限大洲",
      swotContinentAs: "AS · 亚洲",
      swotContinentEu: "EU · 欧洲",
      swotContinentNa: "NA · 北美洲",
      swotContinentSa: "SA · 南美洲",
      swotContinentAf: "AF · 非洲",
      swotContinentAu: "AU · 澳大利亚 / 大洋洲",
      swotContinentSi: "SI · 西伯利亚",
      swotContinentGr: "GR · 格陵兰",
      swotContinentAr: "AR · 北极",
      swotCycleLabel: "Cycle (1–999)",
      swotCyclePlaceholder: "如 12",
      swotPassLabel: "Pass (1–584)",
      swotPassPlaceholder: "如 245",
      enmapNotePrefix: "德国宇航中心 EnMAP L2A 公开 STAC 目录支持免账号检索空间范围与云量；原始 224 波段归档受 DLR EOC CAS 网页单点登录保护，检索确认景号后请前往",
      enmapNoteSuffix: "门户登录下载。",
      s1GrdLabel: "优先极化通道 (AWS COG)",
      s1GrdAria: "Sentinel-1 GRD 极化通道",
      s1GrdVv: "VV · 双极化主通道（默认推荐）",
      s1GrdVh: "VH · 交叉极化（植被与水体）",
      s1GrdHh: "HH · 单/双极化水平同极化",
      s1GrdHv: "HV · 水平垂直交叉极化",
      noaaLabel: "气象预报与观测模式",
      noaaAria: "NOAA AWS 气象模式",
      noaaGfs: "NOAA GFS 0.25° (.idx 按变量 HTTP Range 子集)",
      noaaGoes19: "GOES-19 East ABI L2 (.nc 云辐射扫描)",
      noaaGoes18: "GOES-18 West ABI L2 (.nc 云辐射扫描)",
      overtureLabel: "Overture 开放矢量主题",
      overtureAria: "Overture 开放矢量主题",
      ovBuildings: "buildings · 全球建筑轮廓范围 (GeoParquet)",
      ovTransport: "transportation · 道路交通路网",
      ovPlaces: "places · 全球兴趣点 POI",
      ovDivisions: "divisions · 行政边界划分",
      ovAddresses: "addresses · 开源门址数据",
      ovBase: "base · 地表水系与土地基础要素",
      jrcRecurrence: "recurrence · 年际地表水复现频率 (%)",
      jrcTransitions: "transitions · 1984-2021 水体类型演变转移",
      alosLinci: "linci · 局部入射角 (Local Incidence Angle)",
      igsEsa: "ESA (欧空局快速/最终电离层)",
      era5ModeSingle: "指定日期 + UTC 整点时刻",
      era5ModeRange: "时间段序列",
      era5ObsDate: "观测日期 (UTC)",
      era5UtcHourLabel: "UTC 整点时刻 (00:00–23:00)",
      era5DailyHourHint: "已选「日汇总 (Daily Summary)」，整天合并输出不区分单小时整点。",
      singleObsDate: "观测日期",
      globalNoAoiHint: "当前数据源为全球统一格网/历书产品，无需划定局部研究区 AOI。",
      yearRangeStart: "起始年份",
      yearRangeEnd: "结束年份",
      trackLabel: "Track（可选）",
      trackPlaceholder: "如 142（留空不限）",
      frameLabel: "Frame（可选）",
      framePlaceholder: "如 104 / 留空不限",
      eqMinMagLabel: "最小震级 (Mw ≥)",
      eqMaxMagLabel: "最大震级（可选）",
      eqMaxDepthLabel: "最大震源深度 km（可选）",
      optionalPlaceholder: "留空不限",
      declassLabel: "锁眼解密历史批次",
      declassAria: "USGS 锁眼解密档案批次",
      declassAll: "全部批次 (Declass 1 + 2 + 3 · 1960–1984)",
      declassCorona2: "Declass 1 · CORONA / ARGON (1960–1972)",
      declassIi: "Declass 2 · KH-7 / KH-9 Mapping (1963–1980)",
      declassIii: "Declass 3 · KH-9 Hexagon (1971–1984)",
      declassDownloadableOnly: "仅看 Free",
      declassOrderNote: "Free 可直接下载；Paid 需前往 EarthExplorer 付费申请扫描。原始扫描件下载后需自行配准。",
      declassDateWarning: "当前检索时间窗未覆盖锁眼卫星服役年份（1960–1984 年），建议一键切回历史窗口后再检索。",
      declassResetDates: "切换为 1960–1984",
      bhoonidhiOrbitLabel: "轨道方向 (Node)",
      bhoonidhiPolLabel: "极化方式 (Polarization)",
      bhoonidhiLookLabel: "侧视方向 (Look Direction)",
      bhoonidhiPlatformLabel: "卫星平台 (ResourceSat)",
      bhoonidhiSensorLabel: "传感器载荷 (IRS-1A)",
      bhoonidhiAll: "全部 (ALL)",
      bhoonidhiEos04Note: "EOS-04 MRS L2B 为地形归一化后向散射幅度与官方叠掩/阴影掩膜产品（ARD），非 InSAR 复数相位输入。",
      bhoonidhiSmNote: "500 m 分辨率表层土壤湿度专题，适合区域水文背景分析，不适合单体滑坡含水量局部观测。",
      bhoonidhiIrs1aNote: "IRS-1A 覆盖 1988–1996 年正射档案（Bhoonidhi 搜索限速每分钟 2 次，建议单次检索控制在 1 年以内）。",
      bhoonidhiIrs1aDateWarning: "当前日期未与 IRS-1A 历史服务期（1988–1996 年）交叉，建议切回历史窗口后再检索。",
      bhoonidhiIrs1aResetDates: "切换为 1989 年窗口",
      operaRtcLayerLabel: "COG 图层选择",
      operaRtcLayerAria: "OPERA RTC-S1 COG 图层",
      operaRtcOrbitLabel: "轨道方向",
      operaRtcAll: "全部",
      operaRtcBurstPlaceholder: "例如 T137_292342_IW1",
      operaRtcStaticDateHint: "静态几何与 ANF 参考层属于单期基准产物，检索时将自动忽略起止日期窗口。",
      operaRtcNote: "交付地理编码后向散射（30 m Gamma0 COG）与静态地形掩膜/入射角层，非 InSAR 相位输入。",
      operaRtcLayerNames: {
        VV: "VV 后向散射 Gamma0 (.tif)",
        VH: "VH 后向散射 Gamma0 (.tif)",
        HH: "HH 后向散射 Gamma0 (.tif)",
        HV: "HV 后向散射 Gamma0 (.tif)",
        MASK: "叠掩 / 阴影 / 水体掩膜 (.tif)",
        STATIC_LOCAL_INCIDENCE: "静态层：局部入射角 (.tif)",
        STATIC_INCIDENCE: "静态层：椭球入射角 (.tif)",
        STATIC_MASK: "静态层：叠掩 / 阴影掩膜 (.tif)",
        STATIC_NLK: "静态层：有效视数 NLK (.tif)",
        STATIC_ANF_SIGMA0: "静态层：ANF Gamma0 转 Sigma0 (.tif)",
        STATIC_ANF_BETA0: "静态层：ANF Gamma0 转 Beta0 (.tif)",
      },
      mpcS1RtcPolLabel: "极化图层选择",
      mpcS1RtcPolAria: "MPC Sentinel-1 RTC 极化图层",
      mpcS1RtcOrbitLabel: "轨道方向",
      mpcS1RtcPlatformLabel: "卫星平台",
      mpcS1RtcPlatformAria: "Sentinel-1 卫星平台",
      mpcS1RtcAll: "全部",
      mpcS1RtcNote: "交付地理编码 10 m Gamma0 后向散射 COG（非 InSAR 相位输入）；下载时支持内置 GDAL 按研究区 AOI 在线局部裁剪。",
      mpcS1RtcPolNames: {
        VV: "VV 同极化后向散射 (.tif)",
        VH: "VH 交叉极化后向散射 (.tif)",
        HH: "HH 同极化（极区/海冰）(.tif)",
        HV: "HV 交叉极化（极区/海冰）(.tif)",
      },
      gemFaultSlipTypeLabel: "断层滑动类型",
      gemFaultSlipTypeAria: "GEM 活动断层滑动类型",
      gemFaultMinRateLabel: "最小净滑移速率 (mm/yr · 可选)",
      gemFaultMinRatePlaceholder: "例如 1.0（留空不限）",
      gemFaultQueryLabel: "断层名称或编目过滤（可选）",
      gemFaultQueryPlaceholder: "例如 Longmenshan / HimaTibetMap",
      gemFaultAll: "全部类型 (ALL)",
      gemFaultReverse: "逆断层 / 逆冲 (Reverse)",
      gemFaultNormal: "正断层 (Normal)",
      gemFaultStrikeSlip: "走滑断层 (Strike-Slip / 左旋右旋)",
      gemFaultSubduction: "俯冲带逆冲 (Subduction)",
      gemFaultSpreading: "扩张脊 (Spreading Ridge)",
      gemFaultNote: "静态活动断层参考矢量（CC BY-SA 4.0 · 无日期过滤）；选中单条或直接点击下载导出含原始 LineString 几何与滑移参数的 GeoJSON。",
    },
  },
  en: {
    modes: {
      search: "Data Search",
      demConvert: "DEM Convert",
      burstSafe: "Burst to .SAFE",
      gee: "GEE Cloud Studio",
    },
    sourceDelivery: {
      title: "Delivery Source & Format",
      s2CdseLabel: "ESA CDSE (Official SAFE Archive)",
      s2CdseSub: "Official ESA archive · Geometric calibration ready · CDSE required",
      s2CogSub: "Microsoft Planetary Computer & AWS Earth Search COGs · Free",
      s2GeeLabel: "Google Earth Engine (Clipped GeoTIFF)",
      s2GeeSub: "Cloud AOI clip · COPERNICUS/S2_SR_HARMONIZED",
      s2L1cCdseLabel: "ESA CDSE (Official SAFE Archive)",
      s2L1cCdseSub: "Public ESA catalog search · CDSE account required for download",
      s2L1cGeeSub: "Cloud AOI clip · COPERNICUS/S2_HARMONIZED",
      l89MpcSub: "Planetary Computer expanded single-band COGs · No account required",
      l89UsgsLabel: "USGS M2M (Official .tar Archive)",
      l89UsgsSub: "Unified catalog search · Official complete .tar archive (USGS account required)",
      l89GeeLabel: "Google Earth Engine (Clipped GeoTIFF)",
      l89GeeSub: "Cloud AOI surface reflectance clip · LANDSAT/LC09/C02/T1_L2",
      demAwsSub: "Amazon Open Data GLO-30 tiles · Free",
      demOtSub: "Subset GeoTIFF by AOI · API Key required",
      demGeeLabel: "Google Earth Engine (Elevation Clip)",
      demGeeSub: "Cloud AOI elevation clip · COPERNICUS/DEM/GLO30",
    },
    demTable: {
      datumEgm2008: "EGM2008 Orthometric",
      datumEgm96: "EGM96 Orthometric",
      datumEgm2008Bare: "EGM2008 Bare-Earth",
      datumEgm96Bare: "EGM96 Bare-Earth",
      datumEgm96Surface: "EGM96 Surface",
      datumWgs84Ellipsoid: "WGS84 Ellipsoidal",
      channelAws: "AWS Public Bucket · Direct Free",
      channelOt: "OpenTopography · API Key",
      channelFabdem: "Public COG (CC BY-NC-SA 4.0 Non-Commercial)",
      channelGem15: "Google Cloud COG (CC BY 4.0 · Excludes China)",
      channelAsf: "ASF Earthdata · Account Required",
      channelEarthdata: "NASA LP DAAC · Earthdata Account Required",
      sourceDatumLabel: "Native Datum: ",
      geoidModelLabel: "Geoid Model: ",
      channelLabel: "Channel: ",
      autoConvertHint: "Automatically converts {geoid} orthometric heights to WGS84 ellipsoid after download and writes SARscape (_dem/.hdr/.sml) + GeoTIFF.",
      estimatedTilesCount: "Est. ~{count} 1°×1° tiles",
      bindAoiFirst: "Bind a study AOI above first",
      calculating: "Calculating…",
      previewPlanBtn: "Preview Tile Plan",
      boundsPrefix: "Extent: ",
      datumPlanPrefix: "Datum Plan: ",
      mosaicArtifactPrefix: "Mosaic Output: ",
    },
    sar: {
      processingLevel: "Processing Level",
      s2L2aTitle: "L2A Surface Reflectance",
      s2L1cTitle: "L1C Top-of-Atmosphere",
      s1RetiredHint: "S1B ceased imaging in Dec 2021. For recent windows, also select S1A / S1C / S1D or leave all unchecked (all included).",
      s1RecentSwitchHint: "Tip: Recent acquisitions are often flown by S1C / S1D. Check S1C / S1D or widen to Last 1Y.",
      nisarLevelTitle: "Product Level",
      onlyLBandNote: " — L-Band only",
      releaseTierTitle: "Release Tier",
      validatedTitle: "Validated: official NASA / ASF science-quality release",
      provisionalTitle: "Provisional: NASA / ASF early commissioning & cal-val release",
      sBandLevelsNote: "S-Band supports 8 official levels (RSLC/GSLC/GCOV/GUNW/GOFF/RIFG/RUNW/ROFF); SME2 is L-Band only.",
      nisarSBandConnected: ": ISRO Bhoonidhi catalog ready, supporting full .h5 & HDF5 HTTP Range AOI subsetting.",
      nisarLBandConnected: ": ASF CMR catalog ready, supporting full .h5 & HDF5 HTTP Range AOI subsetting.",
      nisarLBandRslcOnly: "L-Band RSLC supports ASF search & HDF5 HTTP Range AOI subsetting.",
      polLabel: "Polarization",
      polClearDefault: "Clear (All)",
      iwDualPolHint: "Land IW scenes are usually dual-pol (VV+VH)",
      includeVvVhBtn: "+ Add VV+VH",
      subsetBtnLabel: "AOI Subset",
      subsetTooltipReady: "Open NISAR AOI Subset Workspace (draw region, Frequency & Polarization)",
      subsetTooltipEmpty: "Check at least 1 NISAR scene to open AOI Subset",
      completeDownloadBtn: "Download Full",
      capTruncatedNotice: "Showing newest 2,000 scenes (250 instant, backend per-search cap reached). Narrow date or AOI for earlier scenes.",
    },
    orbitMode: {
      modeLabel: "Orbit Mode",
      byAoiBtn: "Search by AOI / Date",
      localFolderBtn: "Match Local Folder",
      localInputPlaceholder: "SLC directory or ASF .py script path",
      pickScriptTitle: "Choose ASF Sentinel-1 download script or manifest",
      pickScriptFilter: "ASF scripts & manifests (*.py;*.metalink;*.meta4;*.txt;*.urls;*.csv;*.geojson;*.json)",
      pickScriptBtnTitle: "Select ASF script or manifest (.py / .metalink / .txt)",
      scriptBtn: "Script",
      localScanDesc: "Scans a local folder or ASF script for S1A/S1B/S1C/S1D timestamps and matches/downloads missing .EOF precise orbits.",
      aoiQueryDesc: "Queries and downloads precise orbits for your active AOI and date window (or attach during Sentinel-1 download).",
      batchCandidateCount: "{count} candidate scenes in current batch",
      orbitActionHint: "If scenes are checked on the right, downloads their precise orbits first (POEORB preferred, RESORB fallback).",
      matchSourceLabel: "Match Source",
      localSlcFolderOpt: "Local SLC Directory",
      currentResultsOpt: "Current Results",
      localSlcDirectoryLabel: "Local SLC Directory",
      localSlcPlaceholder: "Choose local Sentinel-1 directory",
    },
    convMode: {
      datumFallbackNote: " (Inferred EGM2008 from filename; adjustable manually)",
      formatSupportNote: "Supports local .tif / .tiff / .hgt / .dem files with offline geoid undulation computation.",
      sourceDatumLabel: "Source Vertical Datum",
      activeDatumPrefix: "Active: {datum}",
      autoOption: "Auto-detect (Copernicus→EGM2008 / SRTM→EGM96)",
      egm2008Option: "EGM2008 Orthometric (Copernicus 30m/90m)",
      egm96Option: "EGM96 Orthometric (SRTM / NASADEM / AW3D30)",
      ellipsoidOption: "Already WGS84 Ellipsoidal (Export SARscape only)",
      targetFormatLabel: "Target Output Format",
      formatSarscapeTitle: "SARscape + Ellipsoid TIF",
      formatSarscapeSub: "Write _dem/.hdr/.sml & _ellipsoid.tif",
      formatTifTitle: "WGS84 Ellipsoid TIF Only",
      formatTifSub: "Write GeoTIFF (_ellipsoid.tif)",
      outputDirLabel: "Output Directory (blank = source DEM folder)",
      outputDirPlaceholder: "Same folder as input DEM",
      pickDirTitle: "Select Elevation Output Directory",
      resultHeading: "Elevation Conversion Result",
      previewHeading: "Conversion Plan Preview",
      identifying: "Detecting…",
      previewBtn: "Preview Plan",
      writtenBadge: "Saved",
      readyBadge: "Ready",
      datumConversionPrefix: "Datum: ",
      builtinGeoidNote: " (Built-in {model} geoid)",
      ellipsoidTifPrefix: "Ellipsoid TIF: ",
    },
    gacos: {
      bindAoiNotice: "Set a study AOI first (GACOS requires lon/lat span between 0.05° and 10°)",
      spanPrefix: "Span {lon}° × {lat}°",
      spanTooLarge: "Exceeds GACOS 10° max span per request; narrow your study AOI",
      spanTooSmall: "AOI too small (recommended lon/lat span 0.05°–10°)",
      spanValid: "Within GACOS limits (0.05°–10°)",
      datesHeading: "Acquisition Dates (YYYYMMDD)",
      batchCapBadge: "Max 20/batch",
      pickDateAria: "Pick a GACOS acquisition date",
      addDateBtn: "+ Add",
      pathAria: "Local SLC folder or ASF script path",
      pathPlaceholder: "Folder or ASF .py script path",
      pickSlcDirTitle: "Choose folder with SLC scenes",
      dirBtnTitle: "Browse local SLC folder",
      dirBtn: "Folder",
      pickScriptFilter: "ASF scripts & manifests (*.py;*.metalink;*.meta4;*.txt;*.urls;*.csv;*.geojson;*.json)",
      pickScriptTitle: "Choose ASF script or manifest",
      scriptBtn: "Script",
      scanFailed: "Could not extract SLC dates from the selected directory",
      noYmdFound: "No YYYYMMDD dates recognized in filenames",
      extractedDatesToast: "Extracted {count} acquisition dates",
      scanningBtn: "Scanning...",
      extractDatesBtn: "Extract",
      textareaAria: "GACOS YYYYMMDD date list",
      textareaPlaceholder: "One 8-digit YYYYMMDD per line, e.g.:\n20260501\n20260513",
      invalidDateFmt: "Invalid dates: {tokens} (must be valid YYYYMMDD)",
      validDatesSummary: "{count} valid dates (max 20/batch; {suffix})",
      splitBatchesNote: "will split into {count} batches",
      autoSplitNote: "auto-splits into batches of 20",
      utcHourLabel: "UTC Hour (00–23)",
      utcHourAria: "UTC Hour",
      utcHourUnit: "{h}h",
      utcMinLabel: "UTC Minute (00–59)",
      utcMinAria: "UTC Minute",
      utcMinUnit: "{m}m",
      formatLabel: "GACOS Format",
      formatAria: "GACOS Format",
      asyncEmailNotice: "Note: GACOS delivers results asynchronously via email link to your configured address; no local download folder is needed now.",
      batchPreviewHeading: "GACOS Batch Request Preview",
      syncSubmitLabel: "Companion GACOS Request",
      footerCountLabel: "GACOS ({count} req)",
      importFromResultsBtn: "Import dates from {source} results ({count} dates)",
      importFromResultsCheckedHint: "Checked scenes prioritized",
      zeroBatchBadge: "0 batches · 0 dates",
      emptyPreviewTitle: "0 valid dates — no GACOS batches to submit",
      emptyPreviewDesc: "Add 8-digit YYYYMMDD dates on the left, extract from a local SLC folder or ASF script, or quick-import from Sentinel-1 / Burst search results.",
    },
    xyz: {
      sourcePickerHint: "Tile Source (Built-in incl. Wayback & NASA Daily True Color + Custom)",
      sourcePickerAria: "Tile Source",
      customLabel: "Custom · XYZ / TMS Tile URL Template",
      customUrlLabel: "Custom XYZ / TMS Tile URL Template",
      customUrlPlaceholder: "e.g. https://mt1.google.com/vt/lyrs=s&x={x}&y={y}&z={z}",
      placeholderHelp: "Supported placeholders:",
      ovitalImportToggle: "Import Ovital / JSON Template",
      ovitalImportClose: "Close Import",
      ovitalImportPlaceholder: "Paste Ovital JSON or {$x}/{$y}/{$z}/{$q}/{$inv_y} template URL to auto-normalize placeholders, CRS, and headers",
      ovitalImportApply: "Parse & Apply",
      ovitalImportSuccess: "Template parsed and applied",
      ovitalDetectedBadge: "Detected Ovi template tokens — ready to convert",
      ovitalConvertApplyBtn: "Convert & Apply",
      gibsDateLabel: "Imagery Date (Optional · YYYY-MM-DD, blank = latest)",
      gibsDatePlaceholder: "Latest by default (e.g. 2026-10-15)",
      gibsDateHint: "Keyless NASA GIBS daily true color (max Z9); leave blank for latest mosaic.",
      customHeadersLabel: "Custom HTTP Headers (Optional · Key: Value per line)",
      customHeadersPlaceholder: "Referer: https://example.com/\nAuthorization: Bearer your_token",
      customHeadersHint: "Sent only to your custom tile source; never forwarded to overlays or stored as values in manifests.",
      crsLabel: "Tile CRS & Offset Alignment",
      crsAuto: "Auto (GCJ-02 for AMap)",
      crsWgs84: "WGS84 / CGCS2000 (Standard, no offset)",
      crsGcj02: "GCJ-02 (Auto-deoffset to WGS84)",
      crsAria: "Tile Source CRS",
      zoomHeading: "Zoom Levels (Supports Z1–Z{maxZoom})",
      selectedPrefix: "Selected: {zooms}",
      noneSelected: "None",
      zoomUnsupportedTooltip: "Source max native zoom is Z{maxZoom} (cannot select up to Z{presetMax})",
      clearBtn: "Clear",
      zoomCappedTooltip: "Source max zoom is Z{maxZoom} (cannot download Z{z})",
      estimateHeading: "Tile Size Estimate",
      zoomCount: "{count} zooms",
      selectAoiFirst: "Bind a study AOI to estimate tile count and file size.",
      selectZoomFirst: "Select at least one zoom level (Z1–Z{maxZoom}).",
      tileCountCumulative: "Tiles ({count} periods)",
      tileCountSingle: "Tiles",
      perPeriodCap: "{shown} / {cap} max per period",
      gridSizeLabel: "Grid W × H",
      estTrafficLabel: "Est. Network Traffic",
      estFileSizeLabel: "Est. Output Size",
      estMemoryLabel: "Est. Peak Memory",
      streamingMemValue: "~{mem} · Streaming",
      bigTiffNote: "GeoTIFF streams via pure Rust (no Native GIS, up to 500,000 tiles){cog}",
      bigTiffDetail: "Default EPSG:3857 GeoTIFF uses pure-Rust streaming BigTIFF (no Native GIS needed) with AOI polygon/hole clip, Deflate/LZW/JPEG 75 & pyramids up to 500,000 tiles; PNG/JPG cap 65,536; COG/ENVI/non-3857 warp/GCJ-02 use on-disk streaming up to 500,000 (Native GIS required); PMTiles/MBTiles cap 2,000,000 tiles.",
      bigTiffDetailAria: "View export engine and format limits",
      cogStagingSuffix: " · COG prefers SSD staging",
      compactHeaderTitle: "XYZ Satellite & Basemap Tiles",
      builtinSummarySubtitle: "{count} built-in sources (incl. Wayback) + Custom URL · Mostly free (Tianditu key req.)",
      limitExceededErr: "Requires {total} tiles, exceeding limit of {cap}. Narrow AOI, lower zoom, enable polygon clipping, enable Grid Auto-Split + VRT index for GeoTIFF, or switch to PMTiles/MBTiles (cap 2,000,000).",
      gridSplitSuggestNotice: "Tip: Single BigTIFF exceeds 500,000 tiles. Enable Grid Auto-Split + VRT index below or switch to PMTiles / MBTiles (cap 2,000,000).",
      jpegLimitErr: "Exceeds JPEG 65,535 px limit ({w} × {h} px). Narrow AOI or choose GeoTIFF/COG/MBTiles.",
      waybackPeriodRequiredErr: "Select one or more valid Esri Wayback historical releases first.",
      invalidCustomHeadersErr: "Invalid custom HTTP headers: {error}",
      zoomRangeExceededErr: "Source {source} supports only Z1–Z{maxZoom}. Adjust selected zoom levels and retry.",
      emptyZoomSelectionErr: "Select at least one zoom level before downloading.",
      zoomSupportNote: "Supports Z1–Z{maxZoom}; zooms above cap fall back or remain disabled.",
      exportFormatTitle: "Output Format: {label}",
      exportFormatLabel: "Output Raster / Archive Format",
      exportFormatAria: "Output Format",
      stitchToggleTitle: "Auto-stitch into georeferenced raster mosaic",
      stitchToggleDesc: "Uncheck to export raw loose tiles (cap 200,000).",
      gridSplitLabel: "Grid Auto-Split (+ VRT Mosaic Index)",
      gridSplitAria: "Grid auto-split max dimension",
      gridSplitOff: "Off (Single BigTIFF, up to 500,000 tiles)",
      gridSplit16k: "Split at 16,384 px + VRT index",
      gridSplit32k: "Split at 32,768 px + VRT index (Recommended)",
      polygonClipSavings: "Polygon clip saved {saved} tiles (-{pct}%)",
      clipToAoiTitle: "Clip strictly to AOI polygon",
      clipToAoiDesc: "Crops out-of-bounds pixels with Alpha transparency (except JPEG); archive formats skip exterior tiles and recalculate limits.",
      rateLimitLabel: "Download rate limit & anti-throttle",
      rateLimitAria: "Download Rate Limit",
      rateLimitUnlimited: "Unlimited (auto-backoff on HTTP 429)",
      rateLimitBalanced: "Balanced (max 30 tiles/s · large AOI)",
      rateLimitPolite: "Gentle (max 10 tiles/s · strict hosts)",
      resumeTitle: "Streaming single-file write & resume",
      resumeDesc: "Streams tiles directly into the archive without loose files; re-running resumes remaining tiles.",
      compressionTitle: "Compression: {label}",
      compressionLabel: "Compression",
      compressionAria: "Compression",
      buildOverviewsLabel: "Build internal Overviews (2x / 4x / 8x / 16x)",
      outputCrsLabel: "Output Coordinate Reference System",
      outputCrsAria: "Output CRS",
      outputCrs3857: "EPSG:3857 · Web Mercator (Native Grid)",
      outputCrs4326: "EPSG:4326 · WGS 84 Geographic",
      outputCrs4490: "EPSG:4490 · CGCS2000 Geographic",
      outputCrsAutoUtm: "Auto UTM Zone (Matched to AOI Center)",
      overlaySourceLabel: "Annotation Overlay Layer",
      overlaySourceAria: "Annotation Overlay Layer",
      overlayNone: "None (Base Imagery Only)",
      overlayTiandituCia: "Tianditu Imagery Labels (ZH · Z1–Z18)",
      overlayTiandituCva: "Tianditu Vector Labels (ZH · Z1–Z18)",
      overlayGaodeLabels: "Gaode Transparent Labels (GCJ-02 · Z1–Z18)",
      overlayEsriLabels: "Esri World Boundaries & Places (Z1–Z20)",
      overlayCartoLabels: "Carto Light Place Labels (Z1–Z20)",
      overlayDatumMismatchHint: "Note: Gaode labels use GCJ-02 coordinates and shift several hundred meters relative to WGS84 imagery inside China.",
      downloadPeriodsBtn: "Download {count} Historical Periods",
      downloadMosaicBtn: "Download Tiles & Mosaic",
    },
    geeInline: {
      allCatalogOption: "All Public Catalogs (Default · {total} datasets)",
      themeCatalogOption: "All Datasets in Theme (Default · {count})",
      customAssetSuffix: "{id} · Custom GEE Asset",
      publicCatalogHeading: "GEE Public Catalog ({shown}/{total})",
      selectAssetAria: "Select GEE Public Dataset",
      customAssetLabel: "Advanced: Custom / Private Asset ID",
      customAssetPlaceholder: "e.g. COPERNICUS/S2_SR_HARMONIZED or projects/...",
      customAssetNote: "Lists public collections by default; configure GEE cloud project to export private assets.",
      allCatalogSummarySuffix: "All Public Collections (Default · {total}) · AOI Clip",
      defaultBandsOption: "Recommended Default Bands",
      maxCloudLabel: "Max Cloud Cover",
      polarizationLabel: "Polarization",
      polarizationAria: "Polarization",
      temporalReducerLabel: "Temporal Reducer",
      temporalReducerAria: "Temporal Reducer",
      staticAssetNote: "Static baseline collection: date and cloud filters hidden automatically.",
      targetBandLabel: "Target Band / Variable",
      targetBandAria: "Target Band / Variable",
      openGeeWorkbenchBtn: "Open GEE Cloud Studio →",
      polAll: "All Polarizations (VV / VH / HH / HV)",
      polVv: "VV Co-pol (Sentinel-1)",
      polVh: "VH Cross-pol (Sentinel-1)",
      polHh: "HH Co-pol (ALOS PALSAR)",
      polHv: "HV Cross-pol (ALOS PALSAR)",
      reducerMedian: "Median (Cloud-resistant)",
      reducerMean: "Mean",
      reducerMax: "Max",
      reducerMin: "Min",
      cloudOpt10: "<= 10% (Clear sky)",
      cloudOpt20: "<= 20% (Low cloud)",
      cloudOpt30: "<= 30% (Recommended)",
      cloudOpt50: "<= 50% (Moderate)",
      cloudOpt80: "<= 80% (Relaxed)",
      cloudOpt100: "No cloud limit (100%)",
    },
    resultsExtra: {
      showPreviewTitle: "Show map footprint quicklook",
      hidePreviewTitle: "Hide map footprint quicklook",
      mapPreviewBadge: "Preview ({count})",
      mapPreviewHiddenBadge: "Hidden ({count})",
      clearPreviewsAria: "Clear all map previews",
      clearResultsAria: "Clear search results",
      clearBtn: "Clear list",
      listLoadFailedTitle: "Could not load scene list",
      listLoadFailedDesc: "Catalog retrieval failed; your study area and filters are preserved.",
      searchingTitle: "Searching…",
      searchIncompleteTitle: "Search did not complete",
      searchIncompleteFallback: "Connection interrupted; your study area and filters remain intact.",
      retryBtn: "Retry",
      noMatchTitle: "No matching imagery found",
      noMatchDesc: "Try raising the cloud limit, widening the time window, or switching sources.",
      resetFilterBtn: "Reset Filters",
      emptyLocatedAoi: "Located · {label}",
      emptySelectedAoi: "Study Area Selected",
      emptySearchTitle: "No search started yet",
      emptySearchWithAoiDesc: "Review sensor and date parameters on the left to fetch scenes.",
      emptySearchNoAoiDesc: "Bind a study area on the map and set sensor/time to start.",
      xyzDirectTitle: "Direct Tile Download · No Catalog Search",
      xyzDirectDesc: "Static tile source selected. Pick zoom levels and output format on the left, then click the bottom button to download and stitch directly.",
      xyzDirectNoAoiDesc: "Bind a study area on the map, then choose source, zooms, and output format on the left to download directly.",
      startSearchBtn: "Start Search",
      drawAoiBtn: "Draw Study Area",
    },
    bottomSummary: {
      localSlcFolder: "Local SLC: {name}",
      chooseLocalSlc: "Local Scan: Choose Sentinel-1 directory",
      restrictedAoi: "Extent: {aoi}",
      customAoiName: "Custom AOI",
      globalOrView: "Extent: Global or current view",
      gacosSummary: "{dates} dates · {h}:{m} UTC · {fmt}",
      approxDemTiles: "~{count} tiles",
      elapsedSeconds: "{label} · {sec}s",
      cancelling: "Cancelling",
      abort: "Stop",
      deriveRegisteredNote: "Pre-coregistered geocoded interferometric product; no separate raw SLC precise-orbit fetch required.",
      enmapSearchOnlyNotice: "DLR EnMAP L2A supports public catalog search only; download raw archives at https://eoweb.dlr.de after search.",
    },
    categoryBadge: {
      sar: "SAR",
      orbit: "ORBIT",
      convert: "CONVERT",
      atmo: "ATMOS",
      geodesy: "GEODESY",
      thematic: "THEMATIC",
      optical: "OPTICAL",
      aux: "AUX",
    },
    topicOptions: {
      productVersionLabel: "Product Version",
      productVersionAria: "WorldCover Product Version",
      wcV200: "WorldCover v200 (2021 Latest · 10m)",
      wcV100: "WorldCover v100 (2020 Baseline · 10m)",
      waterLayerLabel: "Surface Water Layer",
      waterLayerAria: "JRC Surface Water Layer",
      jrcOccurrence: "occurrence · Historical Water Frequency (0–100%)",
      jrcExtent: "extent · Maximum Water Mask",
      jrcSeasonality: "seasonality · Permanent vs Seasonal Water",
      jrcChange: "change · Multi-year Occurrence Change",
      alosBandLabel: "Polarization & Mask Band",
      alosBandAria: "ALOS PALSAR Band",
      alosHh: "HH · Horizontal Backscatter (.tif)",
      alosHv: "HV · Cross-Pol Backscatter (.tif)",
      alosMask: "mask · Layover / Shadow / Water Mask (.tif)",
      modisBandLabel: "Vegetation Index Band",
      modisBandAria: "MODIS Index Band",
      modisNdvi: "250m_16_days_NDVI · Normalized Difference Vegetation Index",
      modisEvi: "250m_16_days_EVI · Enhanced Vegetation Index",
      modisQa: "250m_16_days_VI_Quality · QA Mask",
      s5pLabel: "Atmospheric Trace Gas Product (TROPOMI L2)",
      s5pAria: "Sentinel-5P Gas Product",
      s5pNo2: "NO2 · Tropospheric Nitrogen Dioxide",
      s5pCh4: "CH4 · Methane Mixing Ratio",
      s5pSo2: "SO2 · Sulfur Dioxide (Volcanic)",
      s5pCo: "CO · Carbon Monoxide Column",
      s5pO3: "O3 · Total Ozone Column",
      s5pAer: "AER_AI · UV Aerosol Index",
      operaLabel: "OPERA Sub-product Type",
      operaAria: "OPERA Product Subtype",
      operaDisp: "OPERA_L3_DISP-S1_V1 · Surface LOS Displacement",
      operaCslc: "OPERA_L2_CSLC-S1_V1 · Coregistered Geocoded SLC",
      operaRtc: "OPERA_L2_RTC-S1_V1 · Terrain-Corrected Backscatter",
      licsarProductLabel: "Product Type",
      licsarProductAria: "COMET-LiCSAR Product Type",
      licsarCoherence: "Coherence (.geo.cc.tif · Default)",
      licsarUnwrapped: "Unwrapped Phase (.geo.unw.tif)",
      licsarWrapped: "Filtered Wrapped Phase (.geo.diff_pha.tif)",
      licsarDem: "Frame DEM (.geo.hgt.tif)",
      licsarAll: "All Products (Coherence / Unwrapped / Wrapped)",
      era5Label: "Reanalysis Variable Preset",
      era5Aria: "ERA5 Variables",
      era5HourlyInsar: "Hourly Tropospheric T/q/P (InSAR · Recommended)",
      era5HourlyFull: "Full Hourly Atmospheric Grid (Wind/Cloud/Precip)",
      era5Daily: "Daily Aggregated Reanalysis",
      eqLabel: "Minimum Magnitude (Mw)",
      eqAria: "Minimum Magnitude",
      eqMw3: "Mw ≥ 3.0 (Light & Felt Events)",
      eqMw45: "Mw ≥ 4.5 (Moderate+ · Recommended)",
      eqMw55: "Mw ≥ 5.5 (Significant Coseismic Deformation)",
      eqMw65: "Mw ≥ 6.5 (Major Earthquakes)",
      igsLabel: "Ionosphere Analysis Center",
      igsAria: "Ionosphere Analysis Center",
      igsCod: "COD · CODE Final Solution (Univ. Bern)",
      igsIgs: "IGS · IGS Combined Solution",
      igsJpl: "JPL · NASA Jet Propulsion Laboratory",
      nisarOeLabel: "NISAR Ephemeris Type (NISAR_OE)",
      nisarOeAria: "NISAR Orbit Ephemeris",
      nisarOeAll: "ALL · All Ephemerides (POE/MOE/NOE/FOE)",
      nisarOePoe: "POE · Precision Orbit Ephemeris (Highest)",
      nisarOeMoe: "MOE · Medium Orbit Ephemeris",
      nisarOeNoe: "NOE · Nominal Real-Time Ephemeris",
      nisarOeFoe: "FOE · Forecast Orbit Ephemeris",
      nisarOeHint: "Global state vectors (.xml) queried by date range without AOI polygon; download requires Earthdata.",
      podLabel: "Copernicus POD Family",
      podAria: "Copernicus POD Family",
      podAll: "ALL · Sentinel-2 + Sentinel-3 Precise Orbits",
      podHint: "Global precise ephemerides queried by date range without AOI polygon; download requires CDSE.",
      bmLabel: "Black Marble Product Cadence (500m HDF5)",
      bmAria: "Black Marble Cadence",
      bmA3: "VNP46A3 · Monthly Cloud-Free Composite (Recommended)",
      bmA4: "VNP46A4 · Annual Cloud-Free Composite",
      bmA2: "VNP46A2 · Daily Gap-Filled BRDF (Outages)",
      emitLabel: "EMIT Hyperspectral Level (60m · 285 bands)",
      emitAria: "EMIT Scientific Level",
      emitL2a: "EMITL2ARFL · L2A Surface Reflectance (.nc)",
      emitL2b: "EMITL2BMIN · L2B Mineral Identification (.nc)",
      ecoLabel: "ECOSTRESS Thermal / ET Layer (70m COG)",
      ecoAria: "ECOSTRESS Layer",
      ecoLst: "ECO_L2T_LSTE · Land Surface Temp LST (Recommended)",
      ecoEmis: "ECO_L2T_LSTE · Wideband Emissivity (_EmisWB.tif)",
      ecoEt: "ECO_L3T_JET · JPL Daily Evapotranspiration (_ETdaily.tif)",
      swotSubproductLabel: "SWOT L2 Hydrology Product (Version D)",
      swotSubproductAria: "SWOT L2 Sub-product",
      swotAll: "ALL · All Hydrology Products (LakeSP / RiverSP / Raster)",
      swotLakeSp: "LakeSP · Lake WSE & Storage Polygons (.zip Shapefile)",
      swotRiverSp: "RiverSP · River Reach & Node Vectors (.zip Shapefile)",
      swotRaster: "Raster · 100m / 250m WSE Raster (.nc NetCDF-4)",
      swotSubtypeLabel: "Subtype / Resolution",
      swotSubtypeAria: "SWOT L2 Subtype",
      swotSubtypeAll: "All Subtypes",
      swotLakeObs: "Obs · Observed Lake Features",
      swotLakePrior: "Prior · Prior Lake Database (PLD)",
      swotLakeUnassigned: "Unassigned · Unassigned Water Features",
      swotRiverReach: "Reach · River Reach Centerlines & Discharge",
      swotRiverNode: "Node · 200m Spaced River Nodes",
      swotRaster100m: "100m · High-Resolution WSE Raster",
      swotRaster250m: "250m · Standard-Resolution WSE Raster",
      swotContinentLabel: "Continent Pass Region (Optional)",
      swotContinentAria: "SWOT Continent Code",
      swotContinentAll: "Any Continent",
      swotContinentAs: "AS · Asia",
      swotContinentEu: "EU · Europe",
      swotContinentNa: "NA · North America",
      swotContinentSa: "SA · South America",
      swotContinentAf: "AF · Africa",
      swotContinentAu: "AU · Australia / Oceania",
      swotContinentSi: "SI · Siberia",
      swotContinentGr: "GR · Greenland",
      swotContinentAr: "AR · Arctic",
      swotCycleLabel: "Cycle (1–999)",
      swotCyclePlaceholder: "e.g. 12",
      swotPassLabel: "Pass (1–584)",
      swotPassPlaceholder: "e.g. 245",
      enmapNotePrefix: "DLR EnMAP L2A open STAC allows account-free footprint and cloud search. Raw 224-band archives require DLR EOC CAS SSO at",
      enmapNoteSuffix: ".",
      s1GrdLabel: "Preferred Polarization (AWS COG)",
      s1GrdAria: "Sentinel-1 GRD Polarization",
      s1GrdVv: "VV · Primary Channel (Recommended)",
      s1GrdVh: "VH · Cross-Pol (Vegetation & Water)",
      s1GrdHh: "HH · Co-Pol Horizontal",
      s1GrdHv: "HV · Cross-Pol Horizontal/Vertical",
      noaaLabel: "Forecast & Observation Mode",
      noaaAria: "NOAA AWS Mode",
      noaaGfs: "NOAA GFS 0.25° (.idx Byte-Range Variable Subset)",
      noaaGoes19: "GOES-19 East ABI L2 (.nc Cloud & Radiance)",
      noaaGoes18: "GOES-18 West ABI L2 (.nc Cloud & Radiance)",
      overtureLabel: "Overture Open Vector Theme",
      overtureAria: "Overture Vector Theme",
      ovBuildings: "buildings · Global Building Footprints (GeoParquet)",
      ovTransport: "transportation · Road Networks",
      ovPlaces: "places · Global Points of Interest",
      ovDivisions: "divisions · Administrative Boundaries",
      ovAddresses: "addresses · Open Address Points",
      ovBase: "base · Land & Hydrography Base Layers",
      jrcRecurrence: "recurrence · Inter-Annual Water Recurrence (%)",
      jrcTransitions: "transitions · Water Class Transitions (1984-2021)",
      alosLinci: "linci · Local Incidence Angle",
      igsEsa: "ESA (ESA Rapid/Final GIM)",
      era5ModeSingle: "Single Date + UTC Hour",
      era5ModeRange: "Date Range Series",
      era5ObsDate: "Observation Date (UTC)",
      era5UtcHourLabel: "UTC Hour (00:00–23:00)",
      era5DailyHourHint: "Daily Summary outputs daily aggregates without per-hour slicing.",
      singleObsDate: "Observation Date",
      globalNoAoiHint: "Global grid/ephemeris product — no local AOI boundary required.",
      yearRangeStart: "Start Year",
      yearRangeEnd: "End Year",
      trackLabel: "Track (Optional)",
      trackPlaceholder: "e.g. 142",
      frameLabel: "Frame (Optional)",
      framePlaceholder: "e.g. 104 / optional",
      eqMinMagLabel: "Min Magnitude (Mw ≥)",
      eqMaxMagLabel: "Max Magnitude (Optional)",
      eqMaxDepthLabel: "Max Depth km (Optional)",
      optionalPlaceholder: "Optional",
      declassLabel: "Declassified Collection",
      declassAria: "USGS Declassified Collection",
      declassAll: "All Collections (Declass 1 + 2 + 3 · 1960–1984)",
      declassCorona2: "Declass 1 · CORONA / ARGON (1960–1972)",
      declassIi: "Declass 2 · KH-7 / KH-9 Mapping (1963–1980)",
      declassIii: "Declass 3 · KH-9 Hexagon (1971–1984)",
      declassDownloadableOnly: "Free only",
      declassOrderNote: "Free downloads directly; Paid requires a scan order on EarthExplorer. Raw scans need GCP georeferencing after download.",
      declassDateWarning: "Current time window falls outside 1960–1984 mission coverage; reset to the historical window before searching.",
      declassResetDates: "Set 1960–1984",
      bhoonidhiOrbitLabel: "Orbit Direction (Node)",
      bhoonidhiPolLabel: "Polarization",
      bhoonidhiLookLabel: "Look Direction",
      bhoonidhiPlatformLabel: "Platform (ResourceSat)",
      bhoonidhiSensorLabel: "Sensor (IRS-1A)",
      bhoonidhiAll: "All",
      bhoonidhiEos04Note: "EOS-04 MRS L2B provides terrain-normalized backscatter & official layover/shadow masks (ARD); NOT an InSAR SLC phase input.",
      bhoonidhiSmNote: "500 m surface soil moisture for regional hydrological context; NOT suitable for single-landslide water content.",
      bhoonidhiIrs1aNote: "IRS-1A spans 1988–1996 (Bhoonidhi caps search at 2 req/min; keep windows within 1 year).",
      bhoonidhiIrs1aDateWarning: "Current dates fall outside IRS-1A mission coverage (1988–1996); reset before searching.",
      bhoonidhiIrs1aResetDates: "Set 1989 Window",
      operaRtcLayerLabel: "COG Layer",
      operaRtcLayerAria: "OPERA RTC-S1 COG Layer",
      operaRtcOrbitLabel: "Orbit Direction",
      operaRtcAll: "All",
      operaRtcBurstPlaceholder: "e.g. T137_292342_IW1",
      operaRtcStaticDateHint: "Static geometry/ANF layers are baseline reference products; search omits the date range filter.",
      operaRtcNote: "Delivers geocoded 30 m Gamma0 backscatter and static mask/incidence COGs; NOT an InSAR phase input.",
      operaRtcLayerNames: {
        VV: "VV Gamma0 Backscatter (.tif)",
        VH: "VH Gamma0 Backscatter (.tif)",
        HH: "HH Gamma0 Backscatter (.tif)",
        HV: "HV Gamma0 Backscatter (.tif)",
        MASK: "Layover / Shadow / Water Mask (.tif)",
        STATIC_LOCAL_INCIDENCE: "Static: Local Incidence Angle (.tif)",
        STATIC_INCIDENCE: "Static: Ellipsoid Incidence Angle (.tif)",
        STATIC_MASK: "Static: Layover / Shadow Mask (.tif)",
        STATIC_NLK: "Static: Number of Looks (.tif)",
        STATIC_ANF_SIGMA0: "Static: ANF Gamma0 to Sigma0 (.tif)",
        STATIC_ANF_BETA0: "Static: ANF Gamma0 to Beta0 (.tif)",
      },
      mpcS1RtcPolLabel: "Polarization Layer",
      mpcS1RtcPolAria: "MPC Sentinel-1 RTC Polarization Layer",
      mpcS1RtcOrbitLabel: "Orbit Direction",
      mpcS1RtcPlatformLabel: "Satellite Platform",
      mpcS1RtcPlatformAria: "Sentinel-1 Satellite Platform",
      mpcS1RtcAll: "All",
      mpcS1RtcNote: "Delivers geocoded 10 m Gamma0 backscatter COGs (NOT an InSAR phase input); downloads automatically crop to AOI via built-in GDAL when available.",
      mpcS1RtcPolNames: {
        VV: "VV Co-pol Backscatter (.tif)",
        VH: "VH Cross-pol Backscatter (.tif)",
        HH: "HH Co-pol (Polar / Sea Ice) (.tif)",
        HV: "HV Cross-pol (Polar / Sea Ice) (.tif)",
      },
      gemFaultSlipTypeLabel: "Fault Slip Type",
      gemFaultSlipTypeAria: "GEM Active Fault Slip Type",
      gemFaultMinRateLabel: "Min Net Slip Rate (mm/yr · Optional)",
      gemFaultMinRatePlaceholder: "e.g. 1.0 (blank = all)",
      gemFaultQueryLabel: "Fault Name or Catalog Filter (Optional)",
      gemFaultQueryPlaceholder: "e.g. San Andreas / HimaTibetMap",
      gemFaultAll: "All Types (ALL)",
      gemFaultReverse: "Reverse / Thrust",
      gemFaultNormal: "Normal",
      gemFaultStrikeSlip: "Strike-Slip (Dextral / Sinistral)",
      gemFaultSubduction: "Subduction Thrust",
      gemFaultSpreading: "Spreading Ridge",
      gemFaultNote: "Static active fault vector layer (CC BY-SA 4.0 · non-temporal); select a row or download directly to export verbatim GeoJSON LineString traces and slip attributes.",
    },
  },
  ja: {
    modes: {
      search: "データ検索",
      demConvert: "DEM 変換",
      burstSafe: "Burst → .SAFE 再構築",
      gee: "GEE クラウド作図",
    },
    sourceDelivery: {
      title: "取得元と形式",
      s2CdseLabel: "ESA CDSE (公式 SAFE アーカイブ)",
      s2CdseSub: "ESA 公式原本 · 幾何補正・研究向け · CDSE アカウント要",
      s2CogSub: "Microsoft Planetary Computer & AWS Earth Search 単バンド COG · 無料",
      s2GeeLabel: "Google Earth Engine (切り抜き GeoTIFF)",
      s2GeeSub: "クラウド AOI 切り抜き · COPERNICUS/S2_SR_HARMONIZED",
      s2L1cCdseLabel: "ESA CDSE (公式 SAFE アーカイブ)",
      s2L1cCdseSub: "ESA 公開カタログ検索 · 取得に CDSE アカウント要",
      s2L1cGeeSub: "クラウド AOI 切り抜き · COPERNICUS/S2_HARMONIZED",
      l89MpcSub: "Planetary Computer 単バンド COG 展開セット · アカウント不要",
      l89UsgsLabel: "USGS M2M (公式 .tar アーカイブ)",
      l89UsgsSub: "公開カタログ検索 · USGS 公式完全 .tar 納品（USGS アカウント要）",
      l89GeeLabel: "Google Earth Engine (切り抜き GeoTIFF)",
      l89GeeSub: "クラウド AOI 地表面反射率出力 · LANDSAT/LC09/C02/T1_L2",
      demAwsSub: "AWS Open Data GLO-30 原本タイル · 無料",
      demOtSub: "AOI 統合 GeoTIFF · API Key 要",
      demGeeLabel: "Google Earth Engine (標高切り抜き)",
      demGeeSub: "クラウド AOI 標高出力 · COPERNICUS/DEM/GLO30",
    },
    demTable: {
      datumEgm2008: "EGM2008 正標高",
      datumEgm96: "EGM96 正標高",
      datumEgm2008Bare: "EGM2008 裸地正標高",
      datumEgm96Bare: "EGM96 裸地正標高",
      datumEgm96Surface: "EGM96 表層正標高",
      datumWgs84Ellipsoid: "WGS84 楕円体高",
      channelAws: "AWS 公開バケット · アカウント不要",
      channelOt: "OpenTopography · API Key 要",
      channelFabdem: "公開 COG（CC BY-NC-SA 4.0 非商用）",
      channelGem15: "Google Cloud 公開 COG（CC BY 4.0 · 中国本土除く）",
      channelAsf: "ASF Earthdata · アカウント要",
      channelEarthdata: "NASA LP DAAC · Earthdata アカウント要",
      sourceDatumLabel: "元鉛直基準：",
      geoidModelLabel: "ジオイドモデル：",
      channelLabel: "配信元：",
      autoConvertHint: "取得後に自動で {geoid} 正標高 → WGS84 楕円体高へ変換し、SARscape 標準 (_dem/.hdr/.sml) と GeoTIFF を生成します。",
      estimatedTilesCount: "対象約 {count} 枚の 1°×1° タイル",
      bindAoiFirst: "上部の地図または検索から AOI を設定してください",
      calculating: "計算中…",
      previewPlanBtn: "タイル計画をプレビュー",
      boundsPrefix: "範囲：",
      datumPlanPrefix: "基準変換：",
      mosaicArtifactPrefix: "結合成果：",
    },
    sar: {
      processingLevel: "処理レベル (Processing Level)",
      s2L2aTitle: "L2A 地表面反射率",
      s2L1cTitle: "L1C 大気上端反射率",
      s1RetiredHint: "S1B は 2021年12月に運用終了しました。近年の検索では S1A / S1C / S1D の併用か全未選択（全対象）を推奨します。",
      s1RecentSwitchHint: "ヒント：最近の軌道は S1C / S1D が引き継いでいます。少ない場合は S1C / S1D や「1年」をお試しください。",
      nisarLevelTitle: "プロダクトレベル",
      onlyLBandNote: " — L-Band 専用レベル",
      releaseTierTitle: "公開ティア (Release Tier)",
      validatedTitle: "Validated：NASA / ASF 公式検証済みサイエンス版",
      provisionalTitle: "Provisional：初期試運用・校正段階の暫定版",
      sBandLevelsNote: "S-Band は RSLC/GSLC/GCOV/GUNW/GOFF/RIFG/RUNW/ROFF の 8 種類に対応。SME2 は L-Band 専用です。",
      nisarSBandConnected: "：ISRO Bhoonidhi 検索に接続済み。完全版 .h5 および HTTP Range による AOI 切り抜きに対応。",
      nisarLBandConnected: "：ASF CMR 検索に接続済み。完全版 .h5 および HTTP Range による AOI 切り抜きに対応。",
      nisarLBandRslcOnly: "L-Band RSLC は ASF 検索および HTTP Range 切り抜きに対応しています。",
      polLabel: "偏波 (Polarization)",
      polClearDefault: "クリア (全選択)",
      iwDualPolHint: "陸域 IW シーンは通常 2 偏波 (VV+VH) です",
      includeVvVhBtn: "+ VV+VH を追加",
      subsetBtnLabel: "AOI 切り抜き",
      subsetTooltipReady: "NISAR AOI 切り抜きワークスペースを開く",
      subsetTooltipEmpty: "切り抜き対象となる NISAR シーンを選択してください",
      completeDownloadBtn: "完全版を取得",
      capTruncatedNotice: "最新 2,000 シーンを表示中（単一検索の上限到達）。過去の画像は期間や範囲を絞って検索してください。",
    },
    orbitMode: {
      modeLabel: "軌道取得モード",
      byAoiBtn: "AOI / 日付で検索取得",
      localFolderBtn: "ローカルフォルダーと照合",
      localInputPlaceholder: "SLC フォルダーまたは ASF .py パス",
      pickScriptTitle: "ASF Sentinel-1 ダウンロードスクリプトまたはリストを選択",
      pickScriptFilter: "ASF スクリプト・リスト (*.py;*.metalink;*.meta4;*.txt;*.urls;*.csv;*.geojson;*.json)",
      pickScriptBtnTitle: "ASF スクリプト/リストを選択 (.py / .metalink / .txt)",
      scriptBtn: "スクリプト",
      localScanDesc: "ローカル SLC フォルダーや ASF スクリプト内の S1A/S1B/S1C/S1D 日時を自動解析し、不足している .EOF 精密軌道を照合・取得します。",
      aoiQueryDesc: "現在の AOI と期間から精密軌道を検索・ダウンロードします（Sentinel-1 画像取得時の自動同梱も可能です）。",
      batchCandidateCount: "現在のバッチ候補：{count} シーン",
      orbitActionHint: "右の一覧でシーンを選択している場合、該当シーンの精密軌道を優先取得します（POEORB 優先・RESORB 代替）。",
      matchSourceLabel: "照合ソース",
      localSlcFolderOpt: "ローカル SLC 画像フォルダー",
      currentResultsOpt: "現在の検索結果",
      localSlcDirectoryLabel: "ローカル SLC ディレクトリー",
      localSlcPlaceholder: "ローカル Sentinel-1 フォルダーを選択",
    },
    convMode: {
      datumFallbackNote: "（ファイル名に基準表記がないため EGM2008 として判定）",
      formatSupportNote: ".tif / .tiff / .hgt / .dem ファイルに対応。内蔵ジオイドモデルでオフライン変換します。",
      sourceDatumLabel: "入力 DEM 鉛直基準",
      activeDatumPrefix: "現在の適用：{datum}",
      autoOption: "自動判定 (Copernicus→EGM2008 / SRTM→EGM96)",
      egm2008Option: "EGM2008 正標高 (Copernicus 30m/90m)",
      egm96Option: "EGM96 正標高 (SRTM / NASADEM / AW3D30)",
      ellipsoidOption: "変換済み WGS84 楕円体高 (SARscape 形式出力のみ)",
      targetFormatLabel: "出力形式",
      formatSarscapeTitle: "SARscape + 楕円体高 TIF",
      formatSarscapeSub: "_dem/.hdr/.sml と _ellipsoid.tif を生成",
      formatTifTitle: "WGS84 楕円体高 TIF のみ",
      formatTifSub: "標準 GeoTIFF (_ellipsoid.tif) のみ生成",
      outputDirLabel: "出力先フォルダー（空欄で元ファイルと同場所）",
      outputDirPlaceholder: "入力 DEM と同じフォルダー",
      pickDirTitle: "標高変換の出力先フォルダーを選択",
      resultHeading: "標高変換結果",
      previewHeading: "変換プランプレビュー",
      identifying: "判定中…",
      previewBtn: "プラン確認",
      writtenBadge: "保存済み",
      readyBadge: "検証完了",
      datumConversionPrefix: "基準変換：",
      builtinGeoidNote: "（内蔵 {model} ジオイドモデル）",
      ellipsoidTifPrefix: "楕円体高 TIF：",
    },
    gacos: {
      bindAoiNotice: "先に地図または行政区検索で AOI を設定してください（緯度経度幅 0.05°–10° 以内）",
      spanPrefix: "幅 {lon}° × {lat}°",
      spanTooLarge: "GACOS 1回の最大範囲 (≤ 10°) を超過しています。範囲を縮小してください",
      spanTooSmall: "範囲が小さすぎます（推奨幅 0.05°〜10°）",
      spanValid: "GACOS の範囲条件を満たしています (0.05°–10°)",
      datesHeading: "撮像日リスト（8 桁 YYYYMMDD）",
      batchCapBadge: "1回最大 20件",
      pickDateAria: "追加する GACOS 日付を選択",
      addDateBtn: "+ 追加",
      pathAria: "ローカル SLC フォルダーまたは ASF スクリプト",
      pathPlaceholder: "フォルダーまたは ASF .py パス",
      pickSlcDirTitle: "SLC 画像を含むフォルダーを選択",
      dirBtnTitle: "ローカル SLC フォルダーを参照",
      dirBtn: "参照",
      pickScriptFilter: "ASF スクリプト・リスト (*.py;*.metalink;*.meta4;*.txt;*.urls;*.csv;*.geojson;*.json)",
      pickScriptTitle: "ASF スクリプト・リストを選択",
      scriptBtn: "スクリプト",
      scanFailed: "指定ディレクトリから SLC 日付を読み取れませんでした",
      noYmdFound: "8 桁日付 (YYYYMMDD) を含むファイル名が見つかりませんでした",
      extractedDatesToast: "{count} 件の撮像日を抽出しました",
      scanningBtn: "抽出中...",
      extractDatesBtn: "日付抽出",
      textareaAria: "GACOS 8 桁日付リスト",
      textareaPlaceholder: "1 行につき 1 つの YYYYMMDD を入力：\n20260501\n20260513",
      invalidDateFmt: "無効な日付形式：{tokens}（有効な YYYYMMDD を入力してください）",
      validDatesSummary: "有効な日付 {count} 件（1 回最大 20 件 · {suffix}）",
      splitBatchesNote: "{count} バッチに自動分割して送信",
      autoSplitNote: "20 件ごとに自動分割",
      utcHourLabel: "UTC 時 (00–23)",
      utcHourAria: "UTC 時",
      utcHourUnit: "{h} 時",
      utcMinLabel: "UTC 分 (00–59)",
      utcMinAria: "UTC 分",
      utcMinUnit: "{m} 分",
      formatLabel: "GACOS 出力形式",
      formatAria: "GACOS 出力形式",
      asyncEmailNotice: "補足：GACOS はメール通知による非同期配信のため、設定済みメールアドレスへ結果リンクが送信されます（保存先指定は不要です）。",
      batchPreviewHeading: "GACOS 一括申請プレビュー",
      syncSubmitLabel: "GACOS 同時申請",
      footerCountLabel: "GACOS {count} 件申請",
      importFromResultsBtn: "{source} 検索結果から日付を取込（{count} 日付）",
      importFromResultsCheckedHint: "チェック済みシーンを優先",
      zeroBatchBadge: "0 バッチ · 0 日付",
      emptyPreviewTitle: "有効な日付が 0 件のため、送信待ちの GACOS バッチはありません",
      emptyPreviewDesc: "左側で 8 桁の YYYYMMDD 日付を入力するか、ローカル SLC フォルダ/ASF スクリプトから抽出、または Sentinel-1 / Burst 検索結果から取り込んでください。",
    },
    xyz: {
      sourcePickerHint: "タイルソース（Wayback・NASA 日次トゥルーカラー含む内蔵＋カスタム）",
      sourcePickerAria: "タイルソース選択",
      customLabel: "カスタムソース · XYZ / TMS テンプレート",
      customUrlLabel: "カスタム XYZ / TMS タイル URL テンプレート",
      customUrlPlaceholder: "例: https://mt1.google.com/vt/lyrs=s&x={x}&y={y}&z={z}",
      placeholderHelp: "利用可能な変数：",
      ovitalImportToggle: "Ovital / JSON テンプレート読込",
      ovitalImportClose: "閉じる",
      ovitalImportPlaceholder: "Ovital JSON または {$x}/{$y}/{$z}/{$q}/{$inv_y} 形式の URL を貼り付けると自動で変数・座標系・ヘッダを変換します",
      ovitalImportApply: "解析して適用",
      ovitalImportSuccess: "テンプレートを解析して適用しました",
      ovitalDetectedBadge: "Ovi テンプレート変数を検出しました — ワンクリック変換",
      ovitalConvertApplyBtn: "変換して適用",
      gibsDateLabel: "画像日付（任意 · YYYY-MM-DD、空欄で最新）",
      gibsDatePlaceholder: "空欄で最新（例: 2026-10-15）",
      gibsDateHint: "API キー不要の NASA GIBS 毎日トゥルーカラー（最大 Z9）。空欄で最新を取得します。",
      customHeadersLabel: "カスタム HTTP ヘッダ (任意 · 1行につき Key: Value)",
      customHeadersPlaceholder: "Referer: https://example.com/\nAuthorization: Bearer your_token",
      customHeadersHint: "カスタムソースにのみ送信され、注記オーバーレイやローカル記録には秘密値を保存しません。",
      crsLabel: "座標系・オフセット補正",
      crsAuto: "自動判別（amap は GCJ-02 補正）",
      crsWgs84: "WGS84 / CGCS2000 標準座標 (補正なし)",
      crsGcj02: "GCJ-02 座標を WGS84 へ逆算補正",
      crsAria: "タイルソース座標系",
      zoomHeading: "ズームレベル（Z1〜Z{maxZoom}、複数選択可）",
      selectedPrefix: "選択済み：{zooms}",
      noneSelected: "未選択",
      zoomUnsupportedTooltip: "現在のソースの最大ズームは Z{maxZoom} です (Z{presetMax} 不可)",
      clearBtn: "クリア",
      zoomCappedTooltip: "現在のソースは最大 Z{maxZoom} まで対応（Z{z} は不可）",
      estimateHeading: "タイル容量見積",
      zoomCount: "{count} レベル",
      selectAoiFirst: "先に地図または検索で AOI を設定すると容量を見積もれます。",
      selectZoomFirst: "少なくとも 1 つのズームレベル (Z1–Z{maxZoom}) を選択してください。",
      tileCountCumulative: "タイル枚数 ({count} 時期合計)",
      tileCountSingle: "タイル枚数",
      perPeriodCap: "{shown} / 1時期上限 {cap}",
      gridSizeLabel: "グリッド幅×高",
      estTrafficLabel: "推定通信量",
      estFileSizeLabel: "推定出力サイズ",
      estMemoryLabel: "推定ピークメモリ",
      streamingMemValue: "約 {mem} · ストリーム書込",
      bigTiffNote: "GeoTIFF は純 Rust 直出力（Native GIS 不要・上限 500,000 枚）{cog}",
      bigTiffDetail: "標準 EPSG:3857 GeoTIFF は純 Rust ストリーム BigTIFF（Native GIS 不要、AOI 多角形/中抜き切抜・Deflate/LZW/JPEG 75・ピラミッド対応、上限 500,000 枚）。PNG/JPG 上限 65,536 枚、COG/ENVI/非 3857 再投影/GCJ-02 補正は上限 500,000 枚（Native GIS 必要）、PMTiles/MBTiles 上限 2,000,000 枚。",
      bigTiffDetailAria: "形式別の出力エンジン・上限詳細を表示",
      cogStagingSuffix: " · COG は SSD 一時領域優先",
      compactHeaderTitle: "XYZ 衛星・背景タイル",
      builtinSummarySubtitle: "内蔵 {count} ソース（Wayback 含む）+ カスタム URL · 大部分無料（天地図はキー要）",
      limitExceededErr: "現在の出力モードの上限を超えています（必要 {total} 枚 / 上限 {cap} 枚）。範囲やズームを下げるか、GeoTIFF の「グリッド自動分割 + VRT」を有効にするか、PMTiles/MBTiles（上限 2,000,000 枚）に切り替えてください。",
      gridSplitSuggestNotice: "ヒント：単一 BigTIFF の上限 500,000 枚を超えています。下の「グリッド自動分割 + VRT」または PMTiles / MBTiles（上限 2,000,000 枚）をご利用ください。",
      jpegLimitErr: "JPEG の 1 辺 65,535 px 上限を超えています（{w} × {h} px）。GeoTIFF / COG / MBTiles をお選びください。",
      waybackPeriodRequiredErr: "Wayback パネルで有効な履歴リリースを 1 つ以上選択してください。",
      invalidCustomHeadersErr: "カスタム HTTP ヘッダが無効です：{error}",
      zoomRangeExceededErr: "現在のソース {source} は Z1–Z{maxZoom} のみ対応しています。ズームレベルを調整して再試行してください。",
      emptyZoomSelectionErr: "ダウンロードする前にズームレベルを 1 つ以上選択してください。",
      zoomSupportNote: "最大 Z{maxZoom} まで対応。高倍率タイルが欠損する領域は上位レベルから自動補間されます。",
      exportFormatTitle: "出力形式：{label}",
      exportFormatLabel: "出力ラスタ / アーカイブ形式",
      exportFormatAria: "出力形式",
      stitchToggleTitle: "位置座標付き単一ラスタ画像へ自動結合",
      stitchToggleDesc: "オフ時は元タイルを個別保存（上限 200,000 枚）。",
      gridSplitLabel: "グリッド自動分割 (+ VRT インデックス)",
      gridSplitAria: "グリッド自動分割サイズ",
      gridSplitOff: "オフ（単一 BigTIFF・上限 500,000 枚）",
      gridSplit16k: "16,384 px 分割 + VRT インデックス",
      gridSplit32k: "32,768 px 分割 + VRT インデックス（推奨）",
      polygonClipSavings: "ポリゴン切抜で {saved} 枚削減（-{pct}%）",
      clipToAoiTitle: "AOI ポリゴン輪郭で精密切抜",
      clipToAoiDesc: "結合画像では範囲外ピクセルを Alpha 透過切抜（JPEG 除く）、アーカイブ時は範囲外タイルを除外し上限を再計算します。",
      rateLimitLabel: "ダウンロード速度制限・規制対策",
      rateLimitAria: "ダウンロード速度制限",
      rateLimitUnlimited: "最速（無制限・429 自動バックオフ）",
      rateLimitBalanced: "バランス制限（最大 30 枚/秒・広域推奨）",
      rateLimitPolite: "低速（最大 10 枚/秒・規制回避）",
      resumeTitle: "単一ファイル直書・レジューム",
      resumeDesc: "個別ファイルを残さず直接書込み、中断後の再実行で未取得タイルのみ再開します。",
      compressionTitle: "圧縮方式：{label}",
      compressionLabel: "圧縮方式",
      compressionAria: "圧縮方式",
      buildOverviewsLabel: "内部ピラミッド構築 (2x / 4x / 8x / 16x Overviews)",
      outputCrsLabel: "出力座標参照系 (再投影)",
      outputCrsAria: "出力座標参照系",
      outputCrs3857: "EPSG:3857 · Web メルカトル (元のグリッド)",
      outputCrs4326: "EPSG:4326 · WGS 84 経緯度",
      outputCrs4490: "EPSG:4490 · CGCS2000 経緯度",
      outputCrsAutoUtm: "自動 UTM ゾーン (AOI 中心から自動選択)",
      overlaySourceLabel: "注記オーバーレイ重ね合わせ",
      overlaySourceAria: "注記オーバーレイ",
      overlayNone: "なし (ベース画像のみ)",
      overlayTiandituCia: "天地図 衛星注記 (中国語 · Z1–Z18)",
      overlayTiandituCva: "天地図 ベクタ注記 (中国語 · Z1–Z18)",
      overlayGaodeLabels: "Gaode 透過道路・地名注記 (GCJ-02 · Z1–Z18)",
      overlayEsriLabels: "Esri 世界境界・地名注記 (Z1–Z20)",
      overlayCartoLabels: "Carto ライト地名注記 (Z1–Z20)",
      overlayDatumMismatchHint: "注意：Gaode 注記は GCJ-02 座標のため、中国本土の WGS84 ベース画像と数百mのズレが生じます。",
      downloadPeriodsBtn: "{count} 時期の履歴画像を一括ダウンロード",
      downloadMosaicBtn: "タイル取得＆結合画像出力",
    },
    geeInline: {
      allCatalogOption: "全公開リモートセンシングカタログ（既定・{total} 件）",
      themeCatalogOption: "現在テーマの全データセット（既定・{count} 件）",
      customAssetSuffix: "{id} · カスタム GEE アセット",
      publicCatalogHeading: "GEE 公開カタログ ({shown}/{total})",
      selectAssetAria: "GEE 公開データセットを選択",
      customAssetLabel: "詳細設定：独自・プライベート Asset ID",
      customAssetPlaceholder: "例: COPERNICUS/S2_SR_HARMONIZED または projects/...",
      customAssetNote: "既定では公開コレクションを表示します。GEE プロジェクトを設定するとプライベート資産も出力できます。",
      allCatalogSummarySuffix: "全公開カタログ（既定 {total} 件）· AOI オンライン切り抜き",
      defaultBandsOption: "推奨デフォルトバンド",
      maxCloudLabel: "最大雲量上限",
      polarizationLabel: "偏波チャネル (Polarization)",
      polarizationAria: "偏波チャネル",
      temporalReducerLabel: "時系列集約メソッド",
      temporalReducerAria: "時系列集約メソッド",
      staticAssetNote: "静的な無時相データセットのため、日付・雲量フィルターは非表示です。",
      targetBandLabel: "対象バンド / 物理量",
      targetBandAria: "対象バンドまたは物理量",
      openGeeWorkbenchBtn: "GEE クラウド計算画面へ →",
      polAll: "すべて (VV / VH / HH / HV)",
      polVv: "VV 水平垂直共偏波 (Sentinel-1)",
      polVh: "VH 交差偏波 (Sentinel-1)",
      polHh: "HH 水平共偏波 (ALOS PALSAR)",
      polHv: "HV 交差偏波 (ALOS PALSAR)",
      reducerMedian: "中央値合成 (Median · 外れ値に強い)",
      reducerMean: "平均値 (Mean)",
      reducerMax: "最大値合成 (Max)",
      reducerMin: "最小値合成 (Min)",
      cloudOpt10: "<= 10% (極めて晴天)",
      cloudOpt20: "<= 20% (少雲)",
      cloudOpt30: "<= 30% (推奨デフォルト)",
      cloudOpt50: "<= 50% (標準)",
      cloudOpt80: "<= 80% (緩やか)",
      cloudOpt100: "雲量無制限 (100%)",
    },
    resultsExtra: {
      showPreviewTitle: "地図上のクイックルック表示を有効にする",
      hidePreviewTitle: "地図上のクイックルック表示を隠す",
      mapPreviewBadge: "地図プレビュー ({count})",
      mapPreviewHiddenBadge: "プレビュー非表示 ({count})",
      clearPreviewsAria: "地図プレビューをすべて消去",
      clearResultsAria: "検索結果を消去",
      clearBtn: "一覧をクリア",
      listLoadFailedTitle: "画像リストを読み込めませんでした",
      listLoadFailedDesc: "カタログの取得に失敗しました。設定済みの AOI と条件は保持されています。",
      searchingTitle: "検索中…",
      searchIncompleteTitle: "画像検索が完了しませんでした",
      searchIncompleteFallback: "ソースとの接続が中断されました。設定済みの AOI と条件は保持されています。",
      retryBtn: "再試行",
      noMatchTitle: "条件に一致する画像が見つかりませんでした",
      noMatchDesc: "雲量上限の緩和、期間の拡大、またはソースの切り替えをお試しください。",
      resetFilterBtn: "条件をリセット",
      emptyLocatedAoi: "位置設定済み · {label}",
      emptySelectedAoi: "研究対象領域を選択済み",
      emptySearchTitle: "画像検索はまだ開始されていません",
      emptySearchWithAoiDesc: "左側のセンサー・期間条件を確認して画像を検索してください。",
      emptySearchNoAoiDesc: "先に地図上で研究領域を設定し、センサーと期間を指定してください。",
      xyzDirectTitle: "タイル直接取得モード · カタログ検索不要",
      xyzDirectDesc: "静的タイルソースが選択されています。左側でズームレベルと出力形式を設定し、下のボタンから直接取得・結合できます。",
      xyzDirectNoAoiDesc: "先に地図上で研究領域を選択し、左側でソース・ズーム・出力形式を指定して直接取得してください。",
      startSearchBtn: "検索を開始",
      drawAoiBtn: "対象範囲を描画",
    },
    bottomSummary: {
      localSlcFolder: "ローカル画像フォルダー：{name}",
      chooseLocalSlc: "ローカル走査：Sentinel-1 フォルダーを選択",
      restrictedAoi: "範囲指定：{aoi}",
      customAoiName: "カスタム範囲",
      globalOrView: "範囲：全球または現在の表示域",
      gacosSummary: "{dates} 日分 · {h}:{m} UTC · {fmt}",
      approxDemTiles: "約 {count} タイル",
      elapsedSeconds: "{label} · {sec}秒",
      cancelling: "中止中",
      abort: "中止",
      deriveRegisteredNote: "位置合わせ・幾何補正済みの干渉生成物のため、元の SLC 精密軌道を別途取得する必要はありません。",
      enmapSearchOnlyNotice: "DLR EnMAP L2A は公開カタログ検索のみ対応しています。原版画像は https://eoweb.dlr.de から取得してください。",
    },
    categoryBadge: {
      sar: "レーダー SAR",
      orbit: "軌道",
      convert: "標高変換",
      atmo: "大気",
      geodesy: "測地・災害",
      thematic: "主題図",
      optical: "光学",
      aux: "補助",
    },
    topicOptions: {
      productVersionLabel: "プロダクトバージョン",
      productVersionAria: "WorldCover バージョン",
      wcV200: "WorldCover v200 (2021 最新版 · 10m)",
      wcV100: "WorldCover v100 (2020 基準版 · 10m)",
      waterLayerLabel: "表層水レイヤー (Asset Layer)",
      waterLayerAria: "JRC 表層水レイヤー",
      jrcOccurrence: "occurrence · 過去の水域出現頻度 (0–100%)",
      jrcExtent: "extent · 最大水域マスク",
      jrcSeasonality: "seasonality · 恒久・季節水域分類",
      jrcChange: "change · 水域出現頻度の経年変化",
      alosBandLabel: "偏波・マスクバンド",
      alosBandAria: "ALOS PALSAR バンド",
      alosHh: "HH · 水平同偏波後方散乱 (.tif)",
      alosHv: "HV · 交差偏波後方散乱 (.tif)",
      alosMask: "mask · 倒れ込み/影/水域幾何マスク (.tif)",
      modisBandLabel: "植生指標バンド",
      modisBandAria: "MODIS バンド",
      modisNdvi: "250m_16_days_NDVI · 正規化植生指標 (NDVI)",
      modisEvi: "250m_16_days_EVI · 拡張植生指標 (EVI)",
      modisQa: "250m_16_days_VI_Quality · 品質管理マスク",
      s5pLabel: "大気微量ガス製品 (TROPOMI L2)",
      s5pAria: "Sentinel-5P ガス製品",
      s5pNo2: "NO2 · 対流圏二酸化窒素柱濃度",
      s5pCh4: "CH4 · メタン混合比",
      s5pSo2: "SO2 · 二酸化硫黄柱濃度 (火山監視)",
      s5pCo: "CO · 一酸化炭素総柱濃度",
      s5pO3: "O3 · オゾン総柱濃度",
      s5pAer: "AER_AI · 紫外線エアロゾル指数",
      operaLabel: "OPERA サブプロダクト種別",
      operaAria: "OPERA サブプロダクト",
      operaDisp: "OPERA_L3_DISP-S1_V1 · 地表視線方向変位時系列",
      operaCslc: "OPERA_L2_CSLC-S1_V1 · 位置合わせ済み複素画像 (CSLC)",
      operaRtc: "OPERA_L2_RTC-S1_V1 · 地形放射補正後方散乱 (RTC)",
      licsarProductLabel: "プロダクト種別",
      licsarProductAria: "COMET-LiCSAR プロダクト種別",
      licsarCoherence: "コヒーレンス (.geo.cc.tif · 既定)",
      licsarUnwrapped: "アンラップ位相 (.geo.unw.tif)",
      licsarWrapped: "フィルタ済みラップ位相 (.geo.diff_pha.tif)",
      licsarDem: "フレーム DEM (.geo.hgt.tif)",
      licsarAll: "すべてのプロダクト (コヒーレンス / アンラップ / ラップ位相)",
      era5Label: "再解析変数セット",
      era5Aria: "ERA5 変数セット",
      era5HourlyInsar: "毎時 対流圏温湿圧パラメータ (InSAR 補正 · 推奨)",
      era5HourlyFull: "毎時 気象再解析全グリッド (温湿圧・風・降水)",
      era5Daily: "日次総合統計再解析",
      eqLabel: "最小マグニチュード (Mw)",
      eqAria: "最小マグニチュード",
      eqMw3: "Mw ≥ 3.0 (有感微小・小規模地震)",
      eqMw45: "Mw ≥ 4.5 (中規模以上 · 推奨)",
      eqMw55: "Mw ≥ 5.5 (顕著な地震時地殻変動)",
      eqMw65: "Mw ≥ 6.5 (大地震)",
      igsLabel: "電離層解析センター",
      igsAria: "電離層解析センター",
      igsCod: "COD · ベルン大学 CODE 最終解",
      igsIgs: "IGS · 国際 GNSS 統合解",
      igsJpl: "JPL · NASA ジェット推進研究所解",
      nisarOeLabel: "NISAR 軌道暦グレード (NISAR_OE)",
      nisarOeAria: "NISAR 軌道暦グレード",
      nisarOeAll: "ALL · 全軌道暦 (POE/MOE/NOE/FOE)",
      nisarOePoe: "POE · 精密決定軌道暦 (最高精度)",
      nisarOeMoe: "MOE · 中精度軌道暦",
      nisarOeNoe: "NOE · 公称リアルタイム軌道暦",
      nisarOeFoe: "FOE · 予報軌道暦",
      nisarOeHint: "全球軌道ベクトル (.xml)。AOI 枠指定は不要で、期間により検索できます（取得に Earthdata 要）。",
      podLabel: "Copernicus POD 衛星群",
      podAria: "Copernicus POD 衛星群",
      podAll: "ALL · Sentinel-2 + Sentinel-3 全精密軌道",
      podHint: "全球精密軌道暦。AOI 枠指定不要で期間検索でき、取得には CDSE アカウントが必要です。",
      bmLabel: "Black Marble 夜間光周期 (500m HDF5)",
      bmAria: "Black Marble 周期",
      bmA3: "VNP46A3 · 月次雲除去合成夜間光（推奨）",
      bmA4: "VNP46A4 · 年次雲除去合成夜間光",
      bmA2: "VNP46A2 · 日次月光/BRDF 補正夜間光（停電評価）",
      emitLabel: "EMIT ハイパースペクトルレベル (60m · 285 バンド)",
      emitAria: "EMIT レベル",
      emitL2a: "EMITL2ARFL · L2A 地表面反射率 (.nc)",
      emitL2b: "EMITL2BMIN · L2B 鉱物同定・存在比 (.nc)",
      ecoLabel: "ECOSTRESS 熱赤外・蒸発散レイヤー (70m COG)",
      ecoAria: "ECOSTRESS レイヤー",
      ecoLst: "ECO_L2T_LSTE · L2T 地表面温度 LST（推奨）",
      ecoEmis: "ECO_L2T_LSTE · 広帯域射出率 (_EmisWB.tif)",
      ecoEt: "ECO_L3T_JET · JPL 日蒸発散量 (_ETdaily.tif)",
      swotSubproductLabel: "SWOT L2 陸域水文プロダクト (Version D)",
      swotSubproductAria: "SWOT L2 サブプロダクト",
      swotAll: "ALL · 全水文プロダクト (LakeSP / RiverSP / Raster)",
      swotLakeSp: "LakeSP · 湖沼水位・貯水量ベクタ (.zip Shapefile)",
      swotRiverSp: "RiverSP · 河川リーチ・ノードベクタ (.zip Shapefile)",
      swotRaster: "Raster · 100m / 250m 水面標高ラスタ (.nc NetCDF-4)",
      swotSubtypeLabel: "サブタイプ / 解像度",
      swotSubtypeAria: "SWOT L2 サブタイプ",
      swotSubtypeAll: "すべて",
      swotLakeObs: "Obs · 観測湖沼ポリゴン",
      swotLakePrior: "Prior · 事前湖沼データベース (PLD)",
      swotLakeUnassigned: "Unassigned · 未分類水域",
      swotRiverReach: "Reach · 河川リーチ中心線・流量",
      swotRiverNode: "Node · 200m 間隔河川ノード",
      swotRaster100m: "100m · 高解像度水面標高ラスタ",
      swotRaster250m: "250m · 標準解像度水面標高ラスタ",
      swotContinentLabel: "大陸パス区分（任意）",
      swotContinentAria: "SWOT 大陸コード",
      swotContinentAll: "指定なし",
      swotContinentAs: "AS · アジア",
      swotContinentEu: "EU · ヨーロッパ",
      swotContinentNa: "NA · 北アメリカ",
      swotContinentSa: "SA · 南アメリカ",
      swotContinentAf: "AF · アフリカ",
      swotContinentAu: "AU · オーストラリア / オセアニア",
      swotContinentSi: "SI · シベリア",
      swotContinentGr: "GR · グリーンランド",
      swotContinentAr: "AR · 北極",
      swotCycleLabel: "Cycle (1–999)",
      swotCyclePlaceholder: "例: 12",
      swotPassLabel: "Pass (1–584)",
      swotPassPlaceholder: "例: 245",
      enmapNotePrefix: "DLR EnMAP L2A 公開 STAC ではアカウント不要でフットプリントと雲量を検索可能。原本 224 バンドの取得は",
      enmapNoteSuffix: "より DLR SSO ログインで行ってください。",
      s1GrdLabel: "優先偏波チャネル (AWS COG)",
      s1GrdAria: "Sentinel-1 GRD 偏波",
      s1GrdVv: "VV · 主チャネル（推奨デフォルト）",
      s1GrdVh: "VH · 交差偏波（植生・水域向け）",
      s1GrdHh: "HH · 水平同偏波",
      s1GrdHv: "HV · 水平垂直交差偏波",
      noaaLabel: "気象予報・観測モード",
      noaaAria: "NOAA AWS モード",
      noaaGfs: "NOAA GFS 0.25° (.idx 変数別 Range 切り出し)",
      noaaGoes19: "GOES-19 East ABI L2 (.nc 雲・放射観測)",
      noaaGoes18: "GOES-18 West ABI L2 (.nc 雲・放射観測)",
      overtureLabel: "Overture オープンベクターテーマ",
      overtureAria: "Overture テーマ",
      ovBuildings: "buildings · 全球建物フットプリント (GeoParquet)",
      ovTransport: "transportation · 道路ネットワーク",
      ovPlaces: "places · 全球 POI データ",
      ovDivisions: "divisions · 行政区画境界",
      ovAddresses: "addresses · オープン住所データ",
      ovBase: "base · 水系・基盤土地地物",
      jrcRecurrence: "recurrence · 年間水域再現頻度 (%)",
      jrcTransitions: "transitions · 水域遷移クラス (1984-2021)",
      alosLinci: "linci · 局所入射角 (Local Incidence Angle)",
      igsEsa: "ESA (ESA 高速・最終電離圏)",
      era5ModeSingle: "日付 + UTC 正時指定",
      era5ModeRange: "期間指定（連続時系列）",
      era5ObsDate: "観測日 (UTC)",
      era5UtcHourLabel: "UTC 正時 (00:00–23:00)",
      era5DailyHourHint: "日別集計 (Daily Summary) は時間帯指定なしで日単位出力します。",
      singleObsDate: "観測日",
      globalNoAoiHint: "全地球グリッド／軌道暦製品のため、ローカル AOI 範囲は不要です。",
      yearRangeStart: "開始年",
      yearRangeEnd: "終了年",
      trackLabel: "Track（任意）",
      trackPlaceholder: "例: 142",
      frameLabel: "Frame（任意）",
      framePlaceholder: "例: 104 / 空欄",
      eqMinMagLabel: "最小マグニチュード (Mw ≥)",
      eqMaxMagLabel: "最大マグニチュード（任意）",
      eqMaxDepthLabel: "最大震源深さ km（任意）",
      optionalPlaceholder: "任意（空欄可）",
      declassLabel: "機密解除コレクション",
      declassAria: "USGS 機密解除コレクション",
      declassAll: "全コレクション (Declass 1 + 2 + 3 · 1960–1984)",
      declassCorona2: "Declass 1 · CORONA / ARGON (1960–1972)",
      declassIi: "Declass 2 · KH-7 / KH-9 Mapping (1963–1980)",
      declassIii: "Declass 3 · KH-9 Hexagon (1971–1984)",
      declassDownloadableOnly: "Free のみ",
      declassOrderNote: "Free は直接ダウンロード可、Paid は EarthExplorer で有料スキャン注文が必要です。取得後は GCP 位置合わせが必要です。",
      declassDateWarning: "現在の期間は対象ミッション期間（1960–1984年）と重なりません。履歴期間に切り替えて検索してください。",
      declassResetDates: "1960–1984 に設定",
      bhoonidhiOrbitLabel: "軌道方向 (Node)",
      bhoonidhiPolLabel: "偏波 (Polarization)",
      bhoonidhiLookLabel: "観測方向 (Look Direction)",
      bhoonidhiPlatformLabel: "衛星プラットフォーム (ResourceSat)",
      bhoonidhiSensorLabel: "センサー (IRS-1A)",
      bhoonidhiAll: "すべて",
      bhoonidhiEos04Note: "EOS-04 MRS L2B は地形正規化後方散乱と公式レイオーバー／シャドウマスク (ARD) であり、InSAR 位相用の SLC ではありません。",
      bhoonidhiSmNote: "空間分解能 500 m の広域水文背景データであり、単体地すべりの含水量観測には適しません。",
      bhoonidhiIrs1aNote: "IRS-1A の運用期間は 1988–1996年です（Bhoonidhi の検索上限は毎分 2 回のため 1 年以内を推奨）。",
      bhoonidhiIrs1aDateWarning: "現在の期間は IRS-1A 運用期間（1988–1996年）と重なりません。履歴期間に切り替えてください。",
      bhoonidhiIrs1aResetDates: "1989年期間に設定",
      operaRtcLayerLabel: "COG レイヤー",
      operaRtcLayerAria: "OPERA RTC-S1 COG レイヤー",
      operaRtcOrbitLabel: "軌道方向",
      operaRtcAll: "すべて",
      operaRtcBurstPlaceholder: "例: T137_292342_IW1",
      operaRtcStaticDateHint: "静的幾何・ANF レイヤーは基準プロダクトのため、検索時に期間フィルターを省略します。",
      operaRtcNote: "30 m Gamma0 後方散乱および静的マスク／入射角 COG を提供します（InSAR 位相データではありません）。",
      operaRtcLayerNames: {
        VV: "VV 後方散乱 Gamma0 (.tif)",
        VH: "VH 後方散乱 Gamma0 (.tif)",
        HH: "HH 後方散乱 Gamma0 (.tif)",
        HV: "HV 後方散乱 Gamma0 (.tif)",
        MASK: "レイオーバー／シャドウ／水域マスク (.tif)",
        STATIC_LOCAL_INCIDENCE: "静的層：局所入射角 (.tif)",
        STATIC_INCIDENCE: "静的層：楕円体入射角 (.tif)",
        STATIC_MASK: "静的層：レイオーバー／シャドウマスク (.tif)",
        STATIC_NLK: "静的層：ルック数 (.tif)",
        STATIC_ANF_SIGMA0: "静的層：ANF Gamma0→Sigma0 (.tif)",
        STATIC_ANF_BETA0: "静的層：ANF Gamma0→Beta0 (.tif)",
      },
      mpcS1RtcPolLabel: "偏波レイヤー",
      mpcS1RtcPolAria: "MPC Sentinel-1 RTC 偏波レイヤー",
      mpcS1RtcOrbitLabel: "軌道方向",
      mpcS1RtcPlatformLabel: "衛星プラットフォーム",
      mpcS1RtcPlatformAria: "Sentinel-1 衛星プラットフォーム",
      mpcS1RtcAll: "すべて",
      mpcS1RtcNote: "10 m Gamma0 後方散乱 COG を提供します（InSAR 位相データではありません）。内蔵 GDAL による AOI 部分切り抜き取得に対応します。",
      mpcS1RtcPolNames: {
        VV: "VV 同一偏波 後方散乱 (.tif)",
        VH: "VH 交差偏波 後方散乱 (.tif)",
        HH: "HH 同一偏波（極域・海氷向け）(.tif)",
        HV: "HV 交差偏波（極域・海氷向け）(.tif)",
      },
      gemFaultSlipTypeLabel: "断層すべり型",
      gemFaultSlipTypeAria: "GEM 活断層すべり型",
      gemFaultMinRateLabel: "最小純すべり速度 (mm/yr · 任意)",
      gemFaultMinRatePlaceholder: "例: 1.0（空欄は制限なし）",
      gemFaultQueryLabel: "断層名・カタログ絞り込み（任意）",
      gemFaultQueryPlaceholder: "例: HimaTibetMap",
      gemFaultAll: "全タイプ (ALL)",
      gemFaultReverse: "逆断層 (Reverse)",
      gemFaultNormal: "正断層 (Normal)",
      gemFaultStrikeSlip: "横ずれ断層 (Strike-Slip)",
      gemFaultSubduction: "沈み込み帯逆断層 (Subduction)",
      gemFaultSpreading: "拡大軸 (Spreading Ridge)",
      gemFaultNote: "静的活断層ベクター参照層（CC BY-SA 4.0・日付フィルタなし）。単体選択または一括ダウンロードで元 LineString GeoJSON を書き出します。",
    },
  },
};

export const XYZ_EXPORT_FORMAT_LOCALE: Record<Locale, Record<string, string>> = {
  "zh-CN": {
    gtiff: "GeoTIFF 标准大图 (.tif)",
    cog: "COG 云优化 GeoTIFF (.tif)",
    pmtiles: "PMTiles 云原生单文件瓦片包 (.pmtiles)",
    mbtiles: "MBTiles 离线瓦片库 (.mbtiles)",
    zip: "ZIP 标准瓦片包 (.zip)",
    png: "PNG 整幅大图 + .pgw/.prj",
    jpg: "JPEG 整幅大图 + .jgw/.prj",
    envi: "ENVI 标准栅格 (.bin + .hdr)",
    vrt: "GDAL VRT 虚拟镶嵌 (.vrt)",
  },
  en: {
    gtiff: "GeoTIFF Mosaic (.tif)",
    cog: "Cloud-Optimized GeoTIFF (.tif)",
    pmtiles: "PMTiles Single Archive (.pmtiles)",
    mbtiles: "MBTiles Offline Tile DB (.mbtiles)",
    zip: "ZIP Raw Tile Archive (.zip)",
    png: "PNG Full Mosaic + .pgw/.prj",
    jpg: "JPEG Full Mosaic + .jgw/.prj",
    envi: "ENVI Standard Raster (.bin + .hdr)",
    vrt: "GDAL VRT Virtual Mosaic (.vrt)",
  },
  ja: {
    gtiff: "GeoTIFF 標準大判 (.tif)",
    cog: "COG クラウド最適化 GeoTIFF (.tif)",
    pmtiles: "PMTiles 単一ファイルパッケージ (.pmtiles)",
    mbtiles: "MBTiles オフラインタイル (.mbtiles)",
    zip: "ZIP タイルパッケージ (.zip)",
    png: "PNG 一括画像 + .pgw/.prj",
    jpg: "JPEG 一括画像 + .jgw/.prj",
    envi: "ENVI 標準ラスタ (.bin + .hdr)",
    vrt: "GDAL VRT 仮想モザイク (.vrt)",
  },
};

export const XYZ_COMPRESSION_LOCALE: Record<Locale, Record<string, string>> = {
  "zh-CN": {
    DEFLATE: "Deflate (无损高压缩·推荐)",
    LZW: "LZW (通用 GIS 无损压缩)",
    JPEG: "JPEG 75 (有损高倍率 · 最小体积)",
    WEBP: "WEBP 高倍率有损/无损压缩",
    NONE: "NONE (不压缩)",
  },
  en: {
    DEFLATE: "Deflate (Lossless · Recommended)",
    LZW: "LZW (Standard GIS Lossless)",
    JPEG: "JPEG 75 (Lossy · Smallest)",
    WEBP: "WEBP (Lossy/Lossless)",
    NONE: "NONE (Uncompressed)",
  },
  ja: {
    DEFLATE: "Deflate（可逆高圧縮・推奨）",
    LZW: "LZW（汎用 GIS 可逆圧縮）",
    JPEG: "JPEG 75（非可逆・最小サイズ）",
    WEBP: "WEBP（高効率可逆・非可逆）",
    NONE: "NONE（無圧縮）",
  },
};

export const XYZ_PRESET_BASEMAPS_LOCALE: Record<Locale, Record<string, string>> = {
  "zh-CN": {
    arcgis_satellite: "Esri World Imagery · 全球高清卫星影像",
    esri_wayback: "Esri Wayback · 历史影像存档 (2014–至今)",
    google_satellite: "Google Satellite · 全球高清卫星影像",
    google_hybrid: "Google Hybrid · 卫星影像+地名路网标注",
    gaode_satellite: "高德卫星影像 · 国内高清 (GCJ-02 自动纠偏)",
    tianditu_satellite: "天地图卫星影像 · 国家地理信息公共服务平台",
    arcgis_topo: "Esri World Topographic · 全球地形底图",
    arcgis_hillshade: "Esri World Hillshade · 全球地形晕渲 (Z16)",
    arcgis_hillshade_dark: "Esri World Hillshade Dark · 全球深色地形晕渲 (Z16)",
    arcgis_light_gray: "Esri Light Gray Canvas · 浅灰科研制图底图 (Z16)",
    arcgis_dark_gray: "Esri Dark Gray Canvas · 深灰科研制图底图 (Z16)",
    arcgis_ocean: "Esri World Ocean · 全球海洋水深底图 (Z13)",
    opentopomap: "OpenTopoMap · 全球等高线地形图",
    arcgis_street: "Esri World Street · 全球街道地图",
    google_map: "Google Maps · 全球电子地图",
    gaode_map: "高德电子地图 · 国内路网 (GCJ-02 自动纠偏)",
    tianditu_vector: "天地图矢量底图 · CGCS2000 权威矢量",
    tianditu_terrain: "天地图地形底图 · 国家测绘地形晕渲 (Z14)",
    tianditu_satellite_label: "天地图影像注记 · 透明 PNG 路网地名叠加",
    tianditu_vector_label: "天地图矢量注记 · 透明 PNG 矢量地名叠加",
    tianditu_terrain_label: "天地图地形注记 · 透明 PNG 地形地名叠加",
    eox_sentinel2_2024: "EOX Sentinel-2 2024 · 全球无云年度合成 (Z14)",
    eox_black_marble: "EOX 夜间灯光 · 全球夜光遥感底图 (Z8)",
    nasa_blue_marble: "NASA 蓝弹珠 · 全球地形卫星合成 (Z8)",
    nasa_modis_terra_true_color: "NASA MODIS Terra · 全球每日真彩色 (250m · Z9)",
    nasa_viirs_snpp_true_color: "NASA VIIRS Suomi NPP · 全球每日真彩色 (375m · Z9)",
    osm: "OpenStreetMap · 标准开源街道图",
    carto_light: "Carto Light · 极简浅色科研制图底图",
    carto_dark: "Carto Dark · 极简深色科研制图底图",
  },
  en: {
    arcgis_satellite: "Esri World Imagery · Global Hi-Res Satellite",
    esri_wayback: "Esri Wayback · Historical Satellite Archive (2014–Present)",
    google_satellite: "Google Satellite · Global Hi-Res Satellite",
    google_hybrid: "Google Hybrid · Satellite + Road & Place Labels",
    gaode_satellite: "AMap Satellite · China Hi-Res (Auto GCJ-02 Offset)",
    tianditu_satellite: "Tianditu Satellite · National Geomatics Platform",
    arcgis_topo: "Esri World Topographic · Global Topo Map",
    arcgis_hillshade: "Esri World Hillshade · Global Terrain Hillshade (Z16)",
    arcgis_hillshade_dark: "Esri World Hillshade Dark · Global Dark Hillshade (Z16)",
    arcgis_light_gray: "Esri Light Gray Canvas · Minimal Light Scientific Basemap (Z16)",
    arcgis_dark_gray: "Esri Dark Gray Canvas · Minimal Dark Scientific Basemap (Z16)",
    arcgis_ocean: "Esri World Ocean · Global Bathymetry Basemap (Z13)",
    opentopomap: "OpenTopoMap · Global Contour Map",
    arcgis_street: "Esri World Street · Global Street Map",
    google_map: "Google Maps · Global Vector Basemap",
    gaode_map: "AMap Street · China Road Map (Auto GCJ-02 Offset)",
    tianditu_vector: "Tianditu Vector · CGCS2000 Official Map",
    tianditu_terrain: "Tianditu Terrain · National Shaded Relief (Z14)",
    tianditu_satellite_label: "Tianditu Image Labels · Transparent PNG Overlay",
    tianditu_vector_label: "Tianditu Vector Labels · Transparent PNG Overlay",
    tianditu_terrain_label: "Tianditu Terrain Labels · Transparent PNG Overlay",
    eox_sentinel2_2024: "EOX Sentinel-2 2024 · Global Cloudless Mosaic (Z14)",
    eox_black_marble: "EOX Black Marble · Global Nighttime Lights (Z8)",
    nasa_blue_marble: "NASA Blue Marble · Global Shaded Relief (Z8)",
    nasa_modis_terra_true_color: "NASA MODIS Terra True Color · Daily Global (250m · Z9)",
    nasa_viirs_snpp_true_color: "NASA VIIRS Suomi NPP True Color · Daily Global (375m · Z9)",
    osm: "OpenStreetMap · Open Street Map",
    carto_light: "Carto Light · Minimal Light Basemap",
    carto_dark: "Carto Dark · Minimal Dark Basemap",
  },
  ja: {
    arcgis_satellite: "Esri World Imagery · 全球高精細衛星画像",
    esri_wayback: "Esri Wayback · 過去衛星画像アーカイブ (2014年〜現在)",
    google_satellite: "Google Satellite · 全球衛星画像",
    google_hybrid: "Google Hybrid · 衛星画像＋地名・道路ラベル",
    gaode_satellite: "高徳衛星画像 · 中国本土高精細 (GCJ-02 自動補正)",
    tianditu_satellite: "天地図衛星画像 · 国家地理情報プラットフォーム",
    arcgis_topo: "Esri World Topographic · 全球地形図",
    arcgis_hillshade: "Esri World Hillshade · 全球陰影起伏図 (Z16)",
    arcgis_hillshade_dark: "Esri World Hillshade Dark · 全球ダーク陰影起伏図 (Z16)",
    arcgis_light_gray: "Esri Light Gray Canvas · ライトグレー研究背景図 (Z16)",
    arcgis_dark_gray: "Esri Dark Gray Canvas · ダークグレー研究背景図 (Z16)",
    arcgis_ocean: "Esri World Ocean · 全球海洋水深図 (Z13)",
    opentopomap: "OpenTopoMap · 全球等高線地形図",
    arcgis_street: "Esri World Street · 全球市街地図",
    google_map: "Google Maps · 全球電子地図",
    gaode_map: "高徳電子地図 · 中国本土道路網 (GCJ-02 自動補正)",
    tianditu_vector: "天地図ベクター背景図 · CGCS2000",
    tianditu_terrain: "天地図地形図 · 陰影起伏図 (Z14)",
    tianditu_satellite_label: "天地図画像注記 · 透過 PNG オーバーレイ",
    tianditu_vector_label: "天地図ベクター注記 · 透過 PNG オーバーレイ",
    tianditu_terrain_label: "天地図地形注記 · 透過 PNG オーバーレイ",
    eox_sentinel2_2024: "EOX Sentinel-2 2024 · 全球雲なし年間合成 (Z14)",
    eox_black_marble: "EOX ブラックマーブル · 全球夜間光背景図 (Z8)",
    nasa_blue_marble: "NASA ブルーマーブル · 全球衛星地形合成 (Z8)",
    nasa_modis_terra_true_color: "NASA MODIS Terra トゥルーカラー · 毎日全球 (250m · Z9)",
    nasa_viirs_snpp_true_color: "NASA VIIRS Suomi NPP トゥルーカラー · 毎日全球 (375m · Z9)",
    osm: "OpenStreetMap · 標準オープン地図",
    carto_light: "Carto Light · シンプルライト背景図",
    carto_dark: "Carto Dark · シンプルダーク背景図",
  },
};
