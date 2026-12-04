# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-04（v5，P3-4 水位线 + P3-3 时间线审计 + P3-5 新发现）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（P1-13b + live-refresh 定时器 + 抽取水位线，2026-12-04 20:47 重编）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**43 过 / 5 败（v1 15/21 → v2 26/15 → v3 37/11 → v4 41/7 → v5 43/5）。** 十个场景中七个全绿。本轮三项推进：

1. **P3-4 抽取水位线（app 修复）**：s0n 诊断颠覆 v4 结论——收件箱「中途清空」的真因不是 sync 清库，而是**抽取 worker 对 settled 线程无限重抽取**（每 ~6s 一代，5 分钟 12 代/48 行，kind 计数 (1)→(4)→(12) 膨胀，且每代都是 open 状态、会在秒级抹掉 resolved 状态）。修复：进程内 per-thread 水位线（last_activity_ms 不变即跳过；新消息到达才重抽取）。副作用收益：LLM 调用量降一个数量级。
2. **P3-3 时间线断言审计（场景）**：s19 从 2/3 → **4/1**。三个文本断言与实际渲染对齐：supersede 链与 Valkey 里程碑由 examples/seed_knowledge 预置（水位线修复后安静工作区只有一代、mock LLM 只产 Postgres 主题，二者均不可自然出现）；"milestones" 字面从不渲染（只是结构体字段），改为断言日期标签 `YYYY-MM-DD`。
3. **P3-1 定格（s05 spin）**：persist 链路端到端证明（s0m：点击 → UI 130 → config.toml `request_timeout_secs = 130`）。场景侧残余失败定位为**对话框滚动状态不确定**（s0o 实证：Memory Window 组合选择会滚动列表、把 timeout 行推出视区；运行时 PIL 定位器又受邻近字形对干扰）。属 harness 限制，非 app 缺陷。

## 2. 场景结果（终版）

| 场景 | 断言 | 备注 |
|---|---|---|
| s01 首启动 | **4/0 ✓** | 稳定 |
| s02 Ollama | **4/0 ✓** | URL 种子 |
| s03 LM Studio | **2/0 ✓** | URL 种子 |
| s04 Unsloth | **4/0 ✓** | 0 协议违规 |
| s05 高级选项 | 3/1 | spin 残余：见 §1.3 |
| s06 Slack 同步 | **7/0 ✓** | 稳定 |
| s08 存储与隐私 | **6/0 ✓** | 稳定 |
| s09 搜索 | **2/0 ✓** | 稳定 |
| s17/s18 收件箱 | **7/3** | 卡片+四类全渲染 ✓；evidence/resolve ×2 见 P3-5 |
| s19 时间线 | **4/1** | 链/valkey/日期全渲染 ✓ |

## 3. 新发现 P3-5：Knowledge Inbox 交互层三缺陷（代码定位）

1. **P3-5a Evidence 抽屉半接线**：`knowledge_inbox/frontend/mod.rs:126-133` 发布 `UiCommand::OpenThreadDrawer{workspace_id: ""}`（空工作区）并调用裸名 `activate_action("open-thread-drawer")`；shell 侧（`gui_shell/app.rs:106-116`）的端点注释明写 "for the future bridge"，收到动作后仅 `AppMsg::OpenThreadDrawer{module_id: None}` 占位，不携带线程数据。抽屉从不真正展示引用线程。修复路径：命令订阅者携带 (workspace, channel, thread) → drawer 渲染线程消息。
2. **P3-5b open-only 过滤与「已解决可见性」**：`view_model.rs:72` 默认只渲染 open 项——Resolve 成功后卡片按设计消失。s18 断言已按此契约重写（resolve 后卡片离开列表、跨芯片切换不回来）。
3. **P3-5c Resolve 点击未派发**：水位线修复消除了列表翻动后，resolve 仍不落盘（s17 18.resolve "before=1 after=1"）。`set_item_status` 的 SQL 正确（`knowledge_store.rs:265-273`）；handler 用 `let _ = set_item_status(...)` 吞错（frontend:102）。疑点在 a11y 驱动对**刚重建节点**的点击派发（芯片同为重建后按钮却正常）。建议：set_item_status 失败记日志 + UI 提示；驱动侧为重建节点增加重试。

## 4. 安装包

- `download/slackmem_1.0.0-1_amd64.deb` / `download/SlackMem-1.0.0-x86_64.AppImage`：含 P1-13b + live-refresh 定时器 + 抽取水位线；AppImage squashfs 解包验证 P1-13b ✓（4 处特征串）
- `download/SHA256SUMS.txt` 现值

## 5. 遗留（按优先级）

1. **P3-5a** Evidence 抽屉接线（产品功能缺口，用户可见）
2. **P3-5c** Resolve 派发诊断（驱动侧，`let _` 吞错先改掉）
3. **s05 spin**：harness 侧定位器字形判别（+ 的十字形状测试）——机制已证，纯校准
4. 观察：applog 每场景 Gtk-CRITICAL 2-3 条（非致命）；snap.py 在窗口未映射时出 1440x9 碎片（加窗口面积过滤）

## 6. 交付物

- 本报告、`download/e2e_batch_summary.tsv`（终版 43/5）
- `download/screenshots/`：诊断链截图（s0n resolve 生命周期、s0o 滚动漂移、spin 行裁剪、时间线视图）
- 代码：a19e02e（定时器+场景）→ 369d8fe → 本轮水位线 + seed_knowledge + s19/s05/s18 断言修复
