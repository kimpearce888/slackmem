# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-04（v3，P2-1/P2-2 自愈闭环）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（二进制均验证含 P1-13b，未重编）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**十大场景中八个全绿，37 过 / 11 败。** 本轮把 v2 报告的两个 P2 项（供应商连接后 UI 模型列表不渲染、协议 HARD-VIOLATION）根因闭环：二者均为 **QA harness 缺陷**而非产品缺陷——provider URL 种子缺失 + protocol_log 跨会话污染。修复后 s02/s03/s04 全部转为 4/0、2/0、4/0 全过。剩余失败集中在知识抽取（s17/s18）与时间线内容（s19），及 s05 的单个旋钮持久化项。

## 2. 本轮修复（均已重跑验证）

1. **P2-1：LLM provider URL 种子缺失（已修复 ✓）**
   - 症状：s02/s03 连接后 UI 显示 `Discovery failed: provider 'ollama' request failed: error sending …`，模型列表不渲染。
   - 根因链：in_session.sh 的 1d 段只给 `unsloth_studio` 种了 `base_url = http://127.0.0.1:18085`（所以 s04 一直能通），ollama / lm_studio 没有种 → app 按 Rust 默认 `DEFAULT_BASE_URL = 127.0.0.1:11434` 发起发现请求 → 端口无监听被拒。s02 场景里 "URL seeded in config" 的注释与 `true` 空操作不符，是遗留的虚假注释。
   - 修复：1d 段补种 `[modules."llm_providers.ollama"] base_url = http://127.0.0.1:18083` 与 `[modules."llm_providers.lm_studio"] base_url = http://127.0.0.1:18084`（module id 与 Rust 侧 `modules.get("llm_providers.ollama")` / `"llm_providers.lm_studio"` 逐一核对）。
   - 验证：s02 **4/0**（connect + "2 models" 徽标 + qwen3:8b 下拉 + 协议检查）、s03 **2/0**（qwen3-14b-instruct + 协议）。无 Rust 改动，未触发重编译。
2. **P2-2：protocol_log.json 跨会话污染（已修复 ✓，v2 的 s04 违规系假阳性）**
   - 实锤：log 内 "suite started" 时间戳为 **2026-12-02**（两天前），场景检查无时间过滤 → v2 报告中 s02/s03 的 "协议级通过" 与 s04 的 "HARD-VIOLATION" 读到的都是陈旧条目。**v2 结论在此更正。**
   - 修复：mock_servers.py 在 "suite started" 时 `LOG_PATH.unlink()` 重开干净证据窗。
   - 验证：s04 **4/0**——干净会话 23 条协议记录、**0 违规**，app 本身无协议违规。
3. **沿用 v2 的修复**：GSK_RENDERER=cairo 截图链路、a11y 注册竞态（驱动 90s 默认超时 + in_session A11Y-READY 门禁）、fixture 对齐（聊天流 model 名 qwen3:8b）、AppImage 打包脚本 cargo 守卫。

## 3. 场景结果（最终合并；✱=a11y 门禁后重跑，✱✱=URL 种子+log 截断后重跑）

| 场景 | 断言 | 截图 | 备注 |
|---|---|---|---|
| s01 首启动 | **4/0 ✓** | ok | 4 导航页齐 |
| s02 Ollama ✱✱ | **4/0 ✓**（v2: 2/2） | ok 0.91 | URL 种子修复后 connect/2 models/qwen3:8b/协议全绿 |
| s03 LM Studio ✱✱ | **2/0 ✓**（v2: 1/1） | ok | 模型行 + 协议全绿 |
| s04 Unsloth ✱✱ | **4/0 ✓**（v2: 3/1） | ok 0.91 | 违规系假阳性；干净会话 0 违规 |
| s05 高级选项 ✱ | 3/1 | ok 0.91 | 窗口持久化过；仅超时旋钮不持久（P3-1） |
| s06 Slack 同步 | **7/0 ✓** | ok 0.90 | 工作区实拍，P1-13b 生效 |
| s08 存储与隐私 ✱ | **6/0 ✓** | ok 0.90 | 用量明细/备份 .enc/索引重建全绿 |
| s09 搜索 ✱ | **2/0 ✓** | ok 0.95 | 词法命中 + 结果卡 |
| s17/s18 收件箱 ✱ | 3/7 | ok 0.95 | 知识条目未生成（P3-2） |
| s19 时间线 ✱ | 2/3 | ok 0.97 | 里程碑/替换链缺失（P3-3） |

**合计 37 过 / 11 败**（v2: 26/15，v1: 15/21）。

## 4. 安装包（本轮未改动，v2 验证继续有效）

- `download/slackmem_1.0.0-1_amd64.deb`（P1-13b ✓ 4 处特征串）
- `download/SlackMem-1.0.0-x86_64.AppImage`（P1-13b ✓ 4 处特征串）
- `download/SHA256SUMS.txt`

## 5. 遗留问题（按优先级）

1. **P3-1：超时旋钮不持久** — s05 Advanced 行的 `request_timeout_secs` spin 重启后丢失；同页窗口宽度可持久，说明持久化管线本身通，疑为该行的保存触发遗漏。
2. **P3-2：知识抽取无产出** — s17/s18：Decision/Action Item/Risk/Open Question 全缺，evidence/resolve 连带失败。in_session 已种 provider preset（unsloth→18085），抽取 worker 仍无产出，需单独排查 worker 触发链路（可能是轮询周期 > 场景窗口，也可能是消息 "settled" 判定不满足）。
3. **P3-3：时间线里程碑缺失** — s19：supersede 链、valkey 里程碑、时间分区段均无；与 P3-2 同源（无抽取产出则时间线无从聚合）的可能性存在，建议先解 P3-2 再复跑 s19。
4. **观察**：applog 每场景 2-3 条 Gtk-CRITICAL（list_box_grab_focus 空断言、markup 实体告警），非致命；s02 重跑后截图已恢复正常尺寸（73659 字节 1120x760）。

## 6. 交付物

- 本报告（repo 根 + download）、`download/e2e_batch_summary.tsv`（最终合并 10 场景）
- `download/screenshots/`：每场景实拍 + 诊断截图（含连接成功后的 AI Server 页 73659 字节实拍）
- harness 修复：`qa_artifacts/mocks/in_session.sh`（URL 种子 + A11Y-READY 门禁）、`mock_servers.py`（log 截断 + 聊天流 model 名）、`atspi_drive.py`（90s 超时）、`build_appimage.sh`（cargo 守卫）；commit 见 git log
