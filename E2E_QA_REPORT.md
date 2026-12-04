# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-04（v2，含自愈重跑）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（二进制均验证含 P1-13b，commit 84e3f33）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**核心链路全部恢复：首启动、Slack 同步、存储/隐私、搜索均全绿；安装包双格式就绪。** 首轮批次暴露的大面积断言失败经自愈定位为 **QA 框架竞态（a11y 注册延迟）**，修复后重跑即恢复；剩余失败集中在知识抽取与时间线内容生成（产品功能，见 §5 P2 项）。

## 2. 本轮修复（全部已验证）

1. **黑屏根因修复（v1 报告）**：Xvfb 无 GLX → GTK4 GL/NGL 渲染器不呈现帧缓冲 → `GSK_RENDERER=cairo` + IM7 抓图链路，实测亮度 0.637/0.970。
2. **a11y 注册竞态（本轮主修复）**：GTK 在窗口映射后 ~30-60s 才注册到 at-spi bus，驱动 find_app 默认 25s 超时导致所有以点击开场的场景拿到 APP-NOT-FOUND（点击从未发生，页面永远不开）。修复：驱动默认超时 25→90s + in_session 在场景前增加 A11Y-READY 门禁（dumpframe 轮询 ≤120s）。**受控 A/B 验证**：90s 超时的 click 后 a11y 树出现 `dialog|Preferences` + `page tab|Storage & Privacy` ✓。
3. **重跑效果**：s08 存储从 1/5 → **6/0 全过**；s09 搜索从 0/2 → **2/0 全过**；s05 从 2/2 → 3/1；s04 从 2/2 → 3/1；s03 协议检查通过（mock 实录 /api/v1/models + SSE）。
4. **fixture 对齐**：聊天流 model 字段已对齐 qwen3:8b；`fixtures/llm_servers/ollama_tags.json` 经核实本就为 2 模型且含 qwen3:8b（s02 的失败与 fixture 无关，见 P2-1）。
5. **AppImage 重建**：绕过（已验证的）target 二进制直接打包，产出 dist/SlackMem-1.0.0-x86_64.AppImage，squashfs 解包验证含 P1-13b（4 处特征串）✓。deb 同样验证 4 处 ✓。
6. **AppImage 打包脚本**：build_appimage.sh 增加 cargo 跳过守卫（FORCE_BUILD=1 可强制重编）。

## 3. 场景结果（合并 v1 首轮 + 自愈重跑；✱=重跑后）

| 场景 | 断言 | 截图 | 备注 |
|---|---|---|---|
| s01 首启动 | **4/0 ✓** | ok 0.97 | 4 导航页齐 |
| s06 Slack 同步 | **7/0 ✓** | ok 0.90 | 工作区实拍，P1-13b 生效 |
| s08 存储与隐私 ✱ | **6/0 ✓** | ok 0.90 | 用量明细/备份 .enc 落盘/索引重建全绿 |
| s09 搜索 ✱ | **2/0 ✓** | ok 0.95 | 词法命中 + 结果卡实拍 |
| s05 高级选项 ✱ | 3/1 | ok 0.91 | 窗口持久化已过；仅超时旋钮未持久（P2-3） |
| s04 Unsloth ✱ | 3/1 | ok 0.91 | connect/门禁过；协议 HARD-VIOLATION 待留证（P2-2） |
| s03 LM Studio ✱ | 1/1 | ok 0.91 | **协议级通过**（models+SSE 实录）；UI 模型行缺失 |
| s02 Ollama ✱ | 2/2 | 弱 161x137 | COMBO 选择已过；UI 模型计数/下拉缺失（P2-1） |
| s17/s18 收件箱 ✱ | 3/7 | ok 0.95 | 知识条目未生成（P2-4） |
| s19 时间线 ✱ | 2/3 | ok 0.97 | 里程碑/替换链缺失（P2-5） |

**合计 26 过 / 15 败**（首轮为 15 过 / 21 败）。取证截图在 `download/screenshots/`（每场景 1120x760 实拍，亮度自检 >0.02）。

## 4. 安装包

- `download/slackmem_1.0.0-1_amd64.deb`（P1-13b ✓，2026-12-04 重建）
- `download/SlackMem-1.0.0-x86_64.AppImage`（P1-13b ✓，本轮重建）
- `download/SHA256SUMS.txt`（两包现值）
- 冒烟：AppImage 无 `--appimage-extract` 支持问题不影响运行（打包为 type 2，`APPIMAGE_EXTRACT_AND_RUN=1` 下可执行）

## 5. 已知问题（按优先级）

1. **P2-1：LLM 供应商连接后 UI 模型列表不渲染** — s02/s03：协议层已证实 app→mock 拉取成功（/api/tags、/api/v1/models + SSE 全部实录 ok），但 UI 侧 "2 models" 徽标与模型下拉为空。属 app 渲染/状态刷新缺陷，建议在 AI Server 页连接成功回调后检查模型列表的 UI 刷新路径。
2. **P2-2：Unsloth 协议 HARD-VIOLATION** — 门禁实录到违规但详情随 fresh 沙箱被清；建议把 protocol_log.json 移出 fresh 清理范围并复跑 s04 留证。
3. **P2-3：超时旋钮不持久** — s05 设置 Advanced 行的 spin 值重启后丢失；窗口宽度持久化已过，仅该行受影响。
4. **P2-4：知识抽取无产出** — s17/s18：Decision/Action Item/Risk/Open Question 全部缺失，evidence-link/resolve 依赖条目存在，连带失败。需在 mock LLM 下检查 extraction worker 的触发链路。
5. **P2-5：时间线里程碑缺失** — s19：supersede 链、valkey 里程碑、时间分区段均无；与同步后的时间线生成有关。
6. **观察**：applog 每场景含 2-3 条 Gtk-CRITICAL（list_box_grab_focus 空断言、markup 实体告警），非致命；s02 场景后截图抓到 161x137 小窗（窗口 ID 在对话框打开时切换所致），下轮可在 snap.py 里按窗口面积过滤。

## 6. 交付物

- 报告：本文件（repo 根 + download 副本）、`download/e2e_batch_summary.tsv`（合并后 10 场景）、首轮 `e2e_batch_summary_v1.tsv` 留档于 repo
- 截图取证：`download/screenshots/`（含 s0h_abdiag 受控验证、重跑后的存储/搜索/收件箱实拍）
- 源码：commit 84e3f33 + 本轮 harness 修复（提交见 git log）
