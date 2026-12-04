# GeoAgent 两阶段光学影像解译工作流规范（DualLook 范式）

**Document Type:** Agent Workflow Design Specification  
**Status:** Draft (Reference-Informed, Zero Local GPU Dependency)  
**Baseline:** `EOStage` (`PRODUCT.md`, GeoAgent + 现有光学/历史影像预览与 AOI 裁剪能力)

## 1. 背景与目标

在大画布光学遥感影像（如 Sentinel-2、Landsat、Esri Wayback 历史底图或高分瓦片）上直接让通用视觉语言模型（VLM）执行目标排查、灾害巡检或自然语言辅助圈定研究区（AOI）时，常受限于整图分辨率压缩、尺度跨度大、小目标淹没在杂乱背景中。

受遥感推理分割工作 **FFSeg**（*Freeze-and-Fuse for Remote Sensing Reasoning Segmentation*, arXiv:2612.03399）中 **DualLook（整图概览 + 局部放大裁剪二次重提示）** 思路启发，本规范定义一套**无需在桌面端捆绑本地深度学习框架或自建 GPU 推理栈**的 GeoAgent 两阶段光学影像解译工作流：

- 仅依赖用户已配置的通用 VLM（经 `api.eostage.org` 或 BYOK 模型通道）以及 EOStage 现有地图视野、预览与受控裁剪能力；
- 将自然语言解译输出严格限定为**可核验的候选区域（Candidate Region）与地图高亮提示**，由用户显式确认后才转为正式 AOI 或发起数据下载，不破坏 EOStage「先确认、后传输」的数据准备边界。

## 2. 产品与安全边界

1. **不捆绑重型推理依赖**：本工作流属于 GeoAgent 编排策略与技能规程，不向原生 Rust/Tauri 桌面端引入 PyTorch/SAM/CUDA 等重型运行依赖。
2. **明确区分“AI 候选建议”与“科学真值”**：VLM 输出的候选框、置信度与语义说明必须标记为 `ai_candidate`（待人工核验），不得冒充官方目录元数据、地面真值或已验收的灾害编目。
3. **防止隐式大流量传输与越权**：
   - Pass 1 仅使用当前地图视野缩略图或单次受限低分预览；
   - Pass 2 局部裁剪必须设定候选框数量上限（默认 `<= 4`）与单块像素/字节预算上限，禁止因多候选区自动触发全景整包下载；
   - 任何将候选区写入正式 AOI、保存本地文件或启动批量下载的操作，必须由用户在 UI 或对话中显式确认。
4. **隐私与凭据隔离**：发送给 VLM 的仅限用户当前显式授权的视野截图/局部裁剪图与任务文本，不得附带卫星账号凭据、本地路径敏感信息或无关会话上下文。

## 3. 两阶段执行流程（Pass 1 → Pass 2 → 人工确认）

```text
用户自然语言请求（如："帮我排查这片河谷里疑似滑坡或受损桥梁，准备进一步下载影像"）
        │
        ▼
[Pass 1: Full-Scene Overview]
  输入：当前地图视野/低分光学预览图 + 视野地理范围 (WGS84 bbox) + 任务问题
  输出：结构化候选列表 candidates[]（归一化坐标、粗略理由、优先级）
        │
        ├─ 若 candidates 为空或图像云量/分辨率不足 → 明确返回“未检出/证据不足”与建议下一步（换时相/放大视野）
        ▼
[Pass 2: Zoomed-Crop Re-Prompt (DualLook)]
  动作：对 Top-K（默认 K <= 3）候选框做适度外扩（如 15%–25% context padding），
       调用 EOStage 局部高清预览/受控切片，连同原始问题与 Pass 1 粗定位上下文二次重提示 VLM
  输出：修正后的边界框、细粒度特征描述、证据依据与不确定性说明
        │
        ▼
[地图高亮与人工确认]
  动作：将候选多边形换算为 WGS84 GeoJSON 并在地图上高亮展示（标注为 AI 候选）
  出口：用户手动勾选/微调后，选择「设为研究区 AOI」或「仅保留为临时标注」，再进入标准 EOStage 检索与下载流
```

## 4. 建议的结构化数据契约

### 4.1 Pass 1 输出（概览粗定位）

```json
{
  "stage": "pass1_overview",
  "scene_bbox_wgs84": [min_lon, min_lat, max_lon, max_lat],
  "image_dimensions": [width, height],
  "candidates": [
    {
      "id": "cand-1",
      "norm_bbox": [x_min, y_min, x_max, y_max],
      "coarse_reason": "河道北岸可见明显裸土滑塌纹理与道路中断迹象",
      "priority": 1
    }
  ],
  "limitations": ["预览分辨率约 10 m，需局部放大核验细部边界"]
}
```

### 4.2 Pass 2 输出（局部重提示复核）

```json
{
  "stage": "pass2_duallook_refine",
  "candidate_id": "cand-1",
  "crop_bbox_wgs84": [min_lon, min_lat, max_lon, max_lat],
  "refined_norm_bbox": [x_min, y_min, x_max, y_max],
  "refined_bbox_wgs84": [min_lon, min_lat, max_lon, max_lat],
  "verdict": "likely | uncertain | rejected",
  "evidence_summary": "局部放大后可见坡体后缘弧形拉裂缝及前缘堆积扇覆盖路面",
  "uncertainty_notes": "单时相光学影像无法确认形变速率，建议配合 Sentinel-1 InSAR 或多期 Wayback 历史影像复核",
  "provenance": "ai_candidate"
}
```

## 5. 失败处理与降级原则

- **坐标越界或格式非法**：对 `norm_bbox` 强制校验 `[0, 1]` 区间与最小面积阈值；非法输出直接丢弃并记录诊断，不得向地图注入畸形多边形。
- **高云量 / 低分辨率 / 非光学底图**：当当前底图不可辨识时，直接终止 Pass 2 并提示用户切换清晰时相、调整缩放级别或改用对应光学数据源。
- **VLM 不支持视觉输入或配额超限**：明确返回模型能力不足或配额状态，不静默降级为纯文本编造坐标。

## 6. 与后续外部 GPU MCP 分割服务的边界

本规范解决的是**通用 VLM + 轻量桌面工作台**场景下的大画布小目标粗定位与 AOI 辅助圈定。若未来 FFSeg（[zhangyifan25/FFSeg](https://github.com/zhangyifan25/FFSeg)）或同类推理分割模型正式开源完整推理代码、权重与兼容许可，且用户确有「自然语言 → 像素级精确掩码/矢量导出」需求，应按 EOStage 扩展中心边界，将其封装为**可选外部 GPU MCP Connector** 接入，而非合入本机桌面安装包。
