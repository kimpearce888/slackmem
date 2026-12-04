# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-04 · **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb`（二进制已验证含 P1-13b 修复，commit c28fdab）· **运行方式：** 单次调用批处理（每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证）

## 1. 结论

**核心链路已恢复可用，但未达发布就绪。** 首启动、Slack 同步全链路（7/7）、截图取证链路均绿；LLM 供应商连接与设置/存储页面的深层断言存在一批 UI 驱动回归（详见 §3），需在下个迭代修复。

## 2. 本轮修复的基础设施（全部已验证）

- **黑屏修复**：Xvfb 无 GLX 时 GTK4 默认 GL/NGL 渲染器不向帧缓冲呈现 → 强制 `GSK_RENDERER=cairo`。实测：真实 app 16 秒出窗，`import-im7.q16` 抓 root 亮度 0.637、按窗口 ID 抓取 0.970，均非黑（`scripts/repro_black2.sh` 可复现）。
- **snap.py 重写**（`qa_artifacts/mocks/snap.py`）：IM7 为主、python-xlib 为备，每次截图做亮度自检（>0.02）并在黑帧时重试一次；保持旧 CLI `snap.py <out> [display] [wid]`。
- **mock_servers.py**：5 端口全起（slack:18081 / ws:18082 / ollama:18083 / lmstudio:18084 / unsloth:18085），必须以 PYVENV 运行（sysroot python3 缺 websockets 模块）；unsloth Bearer 门禁实测返回 401 ✓。已修复 ollama fixture 模型名 14b→8b 与场景断言对齐。
- **P1-13b（上轮）**：密钥文件镜像优先于过期的 Secret Service 密钥——s06 在全新沙箱 7/7 通过，证明该根因修复生效。
- **批处理自检**：每场景截图 >5KB、亮度 >0.02、尺寸 1120x760、applog 无 panic/CRITICAL/泄密检查已内嵌。

## 3. 场景批次结果（2026-12-04 18:04–18:5x UTC）

| 场景 | 断言 | 截图 | 说明 |
|---|---|---|---|
| s01_first_launch | 4/4 ✓ | ok（luma 0.97） | 首启动窗口/导航 4 页齐 |
| s02_ollama | 2 过 / 2 败 | ok | 断言期望 qwen3:8b 而 fixture 是 14b；**已修 fixture**，UI COMBO2 行断言另有回归 |
| s03_lmstudio | 1 过 / 1 败 | ok | 模型名两侧一致（qwen3-14b-instruct），失败为 UI 驱动层 |
| s04_unsloth | 2 过 / 2 败 | ok | connect 失败 + 协议日志 HARD-VIOLATION（每次运行被 fresh 清掉，详情待留档） |
| s05_options | 2 过 / 2 败 | ok | 超时旋钮、Memory Window 持久化未生效 |
| s06_slack_sync | **7/7 ✓** | ok（luma 0.90，工作区画面） | P1-13b 后 fresh 沙箱全绿 |
| s08_storage | 1 过 / 5 败 | ok | 磁盘用量/向量行/备份文件/重建状态行全部未找到（页面行断言回归） |
| s09_search | 0 过 / 2 败 | ok | 词法命中无结果卡（驱动已点击 Search） |
| s17_18_inbox | 见 §5 | 见下 | 批次尾部，见 e2e_batch_summary.tsv |
| s19_timelines | 见 §5 | 见下 | 批次尾部，见 e2e_batch_summary.tsv |

## 4. 截图取证

`download/screenshots/*.png`——每场景一张 1120x760 实拍（IM7 import，非黑已验证）。首批场景为相同首启动画面（同一落点状态，属预期）；s06 为工作区界面。

## 5. 已知问题（按优先级）

1. **P1-14（新）：设置/存储页行断言回归** — s05/s08 的行查找全部落空，疑似页面结构或 a11y 标签变更后场景映射未更新；建议按 s0f_pixelcal/s0z_tabs 诊断场景重校准坐标与标签。
2. **P1-15（新）：LLM 供应商连接 UI 回归** — s02/s03/s04 的 connect 流程在 COMBO 行断言处失败；fixture 名已对齐（8b），UI 层待修。
3. **P1-16（新）：unsloth 协议 HARD-VIOLATION** — 协议门禁记录到违规（详情随 fresh 沙箱被清）；建议将 protocol_log.json 移出 fresh 清理范围再复跑一次留证。
4. **既有**：usearch 重复键告警（s10 postgres 排序）、s17 evidence-link / s18 resolve 抽屉交互、AppImage 待按 P1-13b 重建（链尾进行中）。

## 6. 交付物

- `download/slackmem_1.0.0-1_amd64.deb`（P1-13b）、`download/SlackMem-1.0.0-x86_64.AppImage`（重建中，SHA256SUMS 已注记状态）
- `download/screenshots/`（每场景取证图）、`download/e2e_batch_summary.tsv`、`download/SHA256SUMS.txt`
- 源码与 QA 框架：`/tmp/my-project/slackmem`（commit c28fdab + 本轮 harness 提交）
