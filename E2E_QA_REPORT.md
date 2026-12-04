# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-04（v4，P3 攻坚：抽取→收件箱渲染链闭环）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（含 P1-13b + 本轮 live-refresh 修复，2026-12-04 20:11 重编）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**41 过 / 7 败（v1 15/21 → v2 26/15 → v3 37/11 → v4 41/7）。** 本轮把 v3 的 P3-2（知识抽取无产出）攻到根：抽取管线在 URL 种子修复后本就产出正常（DB 实证 12 行、4 类俱全、supersede 链 3 代），真正缺的是**收件箱/时间线页面的实时刷新**——两个页面只在交互时重查，后台 worker 落地的新数据永远不显示。修复（app 级，有界定时器）后：收件箱四类知识卡全部渲染断言通过，时间线 topic chips 首次渲染。

## 2. 本轮修复（均已验证）

1. **P3-2 闭环（app + 场景）**：
   - 诊断链（场景 s0i→s0m）：连接失败标签 → 加密库直查（examples/dump_knowledge，SQLCipher PRAGMA key 复用 app 密钥文件）→ **DB 12 行 status=open、四类俱全、supersede 链 3 代**（写路径从未坏过）→ 芯片是过滤开关（点一次过滤单类、点两次恢复全类）→ **a11y 树无 spinbutton** → 窗口几何地面真相（单窗口、origin (20,20)、1440x900 屏）。
   - app 修复：knowledge_inbox + timelines 前端各加**有界 glib 定时刷新**（10s/15s，WeakRef 页面销毁即停）。验证：s17 的 4 个 kind 断言全过、s19 的 topic chips 首次通过。
   - 场景修复：kind 断言改为逐类 fixture 关键词（Postgres 16 / runbook / logical replication / Graviton4）——旧循环对四类用同一个 grep，永不分类。
2. **P3-1 定位（s05 spin）**：persist 链路**证明有效**（s0m 诊断：点 + 一次 → UI 130 → config.toml 落盘 `request_timeout_secs = 130`）。场景失败根因是布局漂移 + 弹层吞点击：PIL 实测 + 按钮新位 (798,683)，Escape 清场后再点。本轮仍未过——下一步用 s0m 式分步诊断核对点击落点与弹层时序。
3. **新发现 P3-4：sync 重连期间知识行被清**：s17 运行中卡片渲染后（kind 全过），chips 瞬时回落 (1)/(0)、列表回到空态，evidence/resolve/status 断言连带失败——指向 realtime sync 重连 reimport 时破坏 knowledge_items（联动 "Reconnecting…" 状态）。建议：import 路径对 knowledge_items 非破坏化。
4. **P2 遗留清零确认**：s02/s03/s04 保持 4/0、2/0、4/0。

## 3. 场景结果（最终合并）

| 场景 | 断言 | 备注 |
|---|---|---|
| s01 首启动 | **4/0 ✓** | 稳定 |
| s02 Ollama | **4/0 ✓** | URL 种子 + 模型渲染全绿 |
| s03 LM Studio | **2/0 ✓** | 同上 |
| s04 Unsloth | **4/0 ✓** | 干净会话 0 协议违规 |
| s05 高级选项 | 3/1 | 仅 spin 校准（机制已证，见 §2.2） |
| s06 Slack 同步 | **7/0 ✓** | 稳定 |
| s08 存储与隐私 | **6/0 ✓** | 稳定 |
| s09 搜索 | **2/0 ✓** | 稳定 |
| s17/s18 收件箱 | **7/3**（v3: 3/7） | 卡片/四类/噪声过滤全绿；evidence/resolve 受 P3-4 连带 |
| s19 时间线 | 2/3 | topic chips 首过；里程碑文本待内容审计 |

**合计 41 过 / 7 败。** 十个场景中六个全绿，四个场景的核心链路断言全过、仅余交互/内容类残留。

## 4. 安装包（本轮重编，均已验证）

- `download/slackmem_1.0.0-1_amd64.deb`（P1-13b + live-refresh ✓）
- `download/SlackMem-1.0.0-x86_64.AppImage`（P1-13b ✓ 4 处特征串，squashfs 解包验证）
- `download/SHA256SUMS.txt`（两包现值）

## 5. 遗留问题（按优先级）

1. **P3-4（新）：sync 重连清知识行** — 见 §2.3；优先级最高的产品问题。
2. **P3-1：s05 spin 校准** — 机制已证（点击→persist→config 全通），剩场景侧落点/时序；app 无需改动。
3. **P3-3：s19 里程碑文本** — "Valkey 8" 里程碑与 "milestones" 字面断言需与聚类产出的实际 section 标题对齐（topic chips 已渲染，内容在 60s 聚类周期内到达）；"superseded by" 链路 DB 中已存在，待 UI 渲染审计。
4. **观察**：applog 每场景 Gtk-CRITICAL 2-3 条（非致命）；s0l 诊断暴露 snap.py 在窗口未映射时输出 1440x9 碎片图（下轮加窗口面积过滤）。

## 6. 交付物

- 本报告（repo 根 + download）、`download/e2e_batch_summary.tsv`（最终合并 41/7）
- `download/screenshots/`：新增诊断链截图（连接失败标签、收件箱芯片刷新、spin 行裁剪、点击落点）
- 代码：commit a19e02e（live-refresh 定时器 + 场景修复 + dump_knowledge 诊断器）；打包产物随本轮重编
