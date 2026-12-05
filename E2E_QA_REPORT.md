# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-05（v6，P3-5 三缺陷修复闭环）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（2026-12-05 01:31 重编：水位线 + live-refresh 变化检测 + Evidence 抽屉接线）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**46 过 / 1 败（v1 15/21 → v2 26/15 → v3 37/11 → v4 41/7 → v5 43/5 → v6 46/1）。** 十个场景中九个全绿；唯一残余是 s05 的 spin 校验（harness 侧，机制已证）。本轮把 v5 报告的 P3-5 三缺陷全部闭环：

1. **P3-5a Evidence 抽屉接线（app 修复）**：真因并非「半接线」——drawer 页（search_explorer 的 inspector）本就完整订阅 `UiCommand::OpenThreadDrawer` 并渲染线程块；真正的断点是 inbox 发布的 `workspace_id: String::new()`（空工作区 → `load_thread_chunks` 零行）+ 我第一版修复把阻塞式 DB 读放在主线程（与抽取 worker 抢连接锁 → 主循环冻结 → drawer reveal 推迟出断言窗口，诊断 s0p2 实证）。最终修复：解析真实 workspace + DB 读移 `std::thread`（命令总线为 tokio broadcast，线程安全）。验证：`17.evidence-link pass`。
2. **P3-5b open-only 契约（场景）**：`build_cards` 默认只渲染 open 项——Resolve 成功后卡片按设计离开列表。断言改为徽章计数制：`Open Questions (N)` → `(N-1)` 且跨芯片切换保持（`18.resolve-status pass 6->5`、`18.status-persists pass`）。
3. **P3-5c 点击派发竞态（app 修复）**：AT-SPI 对**刚被定时器销毁的按钮**返回 True 而 handler 不跑（`CLICKED Evidence` 成功、零 handler 日志）。根治 = live-refresh 定时器加**变化检测**：重查 open 行集，未变化不重建——widget 建一次活到底，交互不再与重建赛跑。另外 resolve/dismiss 的 `let _ =` 吞错全部改为 `info!/warn!` 日志（`resolve persisted item_id=24` 已实证落盘）。

**澄清一处 v5 误判**：s0n 的「12 代/48 行无限重抽取」实为 **12 个不同线程各抽 1 次**（mock 对每线程返回相同 4 项 → 跨线程重复卡片）。水位线的真实价值 = 防 per-thread 跨 tick 重抽；s17 终盘 6 次 scan-complete 对应 6 个线程各一次，行为有界 ✓。

## 2. 场景结果（终版）

| 场景 | 断言 | 备注 |
|---|---|---|
| s01 首启动 | **4/0 ✓** | 稳定 |
| s02 Ollama | **4/0 ✓** | URL 种子 |
| s03 LM Studio | **2/0 ✓** | URL 种子 |
| s04 Unsloth | **4/0 ✓** | 0 协议违规 |
| s05 高级选项 | 3/1 | spin 残余：persist 链路已证（点击 → UI 130 → config.toml），失败属对话框滚动漂移下的像素定位（harness 侧） |
| s06 Slack 同步 | **7/0 ✓** | 稳定 |
| s08 存储与隐私 | **6/0 ✓** | 稳定 |
| s09 搜索 | **2/0 ✓** | 稳定 |
| s17/s18 收件箱 | **9/0 ✓** | 本轮从 7/3 修复 |
| s19 时间线 | **5/0 ✓** | 本轮从 4/1 修复（applog 扫描过：仅剩白名单 grab_focus） |

## 3. 关键诊断链（本轮新增证据）

- **s0p/s0p2**（drawer）：旧二进制下动作触发、sidebar 打开（树中出现 Close），但「Thread Inspector」标题 Label 不进 a11y 树；新二进制第一版修复后 sidebar 反而 3 秒未开 → 主线程冻结假说 → 截图实证 → 移后台线程修复。
- **applog 仪表**：`inbox evidence clicked` / `inbox resolve clicked` / `resolve persisted item_id=24` 三级标记区分「派发 → 持久化 → 刷新」各层，一次定位断点。
- **水位线核算**：scan-complete 计数 = 线程数（6 线程 = 6 次）→ 推翻「6 代重抽」的中间误判，确认 per-thread 跳过生效。

## 4. 安装包

- `download/slackmem_1.0.0-1_amd64.deb`：01:31 构建（水位线 + 变化检测 + Evidence 接线 + 日志仪表），stage 与 target 二进制 cmp 验证一致
- `download/SlackMem-1.0.0-x86_64.AppImage`：同源 01:31 构建，squashfs 解包 P1-13b 特征串 4 处 ✓
- `download/SHA256SUMS.txt` 现值

## 5. 遗留（按优先级）

1. **s05 spin 校准**（harness）：+ 按钮运行时定位器需十字字形判别（当前相邻字形对会误配）；机制已证，纯校准工作
2. **mock 多线程同文**：LLM mock 对每个线程返回相同 4 项 → 收件箱/时间线出现跨线程重复陈述（不影响 app 逻辑验证，但卡片列表观感重复；可让 mock 按 thread 派生变体）
3. **抽屉标题入树**：AdwWindowTitle 与 drawer 页标题 Label 均不出现在 a11y dump（GTK4 a11y 文本接口差异）；如需按标题断言，需升级 dumpframe 的文本提取（GtkAccessibleText）
4. 观察：Gtk-CRITICAL 仅剩 `gtk_list_box_row_grab_focus`（窗口 realize 时 GTK 上游噪声，白名单化）

## 6. 交付物

- 本报告、`download/e2e_batch_summary.tsv`（终版 46/1）
- `download/screenshots/`：诊断链截图（s0p2 冻结窗、抽屉页、spin 行裁剪、收件箱 6 卡视图）
- 代码：cf4b009（v5 水位线）→ 本轮 P3-5 修复（frontend off-main + 变化检测 + 日志仪表）
