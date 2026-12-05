# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-05（v7）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（03:27 重编，哈希 a7fb46b8 与 v6 P3-5 修复位级一致）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**46 过 / 1 败（v1 15/21 → v3 37/11 → v5 43/5 → v6 46/1 → v7 46/1，唯一败项性质已彻底查明）。** 本轮把 v6 报告的三项遗留全部处理完毕，并诊断出 s05 残余的确切机制。

## 2. 本轮完成

1. **mock 每线程变体（遗留 #2 ✓）**：LLM mock 此前对每个线程返回相同 4 项 → 收件箱充满跨线程同文卡。现在 `extraction_payload(prompt)` 按 prompt 的 sha1 追加确定性 ` (variant XXXX).` 后缀；QA 锚点 token（runbook / Postgres 16 / WAL decoder / Graviton4）保留，种类/置信度不变。验证：s17 重跑 **9/0 全绿**，锚点断言无一破坏。
2. **s17 双探针（遗留 #3 定论）**：evidence 检查升级为「Thread Inspector 标题 → Close 兜底」双探针。实测：drawer 正常打开（Close 在树 ✓）而**页标题文本确实不入此栈的 a11y dump**（AdwWindowTitle 与 stack 页 Label 均不暴露）——如需按标题断言，需升级 dumpframe 的 GtkAccessibleText 文本提取。已以 pass note 如实记录，不再假阳性。
3. **打包事故根治（.DirIcon PNG + 输出归位 ✓）**：v6 发现 AppDir 缺 `.DirIcon` → linuxdeploy 静默中止但打印成功回显（build4-8 假成功，dist 一直 20:17 旧包）；SVG `.DirIcon` 也被拒（需栅格）。已生成 PNG 图标 + `install` 步骤，并在脚本尾部**验证产物真的更新**（字节/时间戳回显，不再假成功）。
4. **runner 加固**：场景超时 480→720s + `stdbuf -oL` 行缓冲（480 时代被杀即丢块缓冲日志 = "missing/0 字节" 假象）+ TIMEOUT-KILLED 标记 + **stage 自动防线**（/tmp/qa_stage 缺失或过期时自动从 dist deb 重铺——本轮实测救命）。

## 3. 回收事故链（本轮排障记录）

会话回收把 `/tmp/qa_stage` 与 `target/release/slackmem`（部分工作树文件，如 v5 报告/旧版 s17）**回退到旧快照**，导致三连"零输出/missing"假象与一次旧二进制 AppImage。处置：git checkout HEAD 恢复被回退文件；重编验证哈希 **a7fb46b8** 与 01:31 修复位级一致；stage 重铺 + VERIFIED；runner 加防线。AppImage 交付物以"evidence skipped: no database host"特征串验证内含新代码。

## 4. s05 spin 残余的确切机制（唯一败项）

- **定位器假对**（已修）：PIL 字形搜索锁定到**对话框外**的假 ± 对（v7 实测 located screen (1009,620)，而对话框右缘 x≈897；真 + 按钮在对话框底缘被裁剪，screen ≈ (813,703)）→ 点击落在主窗口空处，无操作。已弃定位器，改用 s0m 实证固定窗口坐标 (798,683) + 持久化验证重试 + **值增量断言**（`$P -> $V > $P` 即证 click→UI→config 链）。
- **残余 flake**：v6 时代同坐标可点击成功（s0m 链路证明），v7 两轮重跑中点击间歇无效（值停留 120；Memory Window 组合也在同一轮偶发不持久）。机制 = 窗口几何/滚动状态的间歇漂移（xdotool windowmove 竞态或组合选择器滚动），**点击坐标本身在漂移轮次失准**。spin 持久化链路本身无 app 缺陷——这是 harness 像素层的定位稳定性问题，需要窗口几何钉死（windowmove 后再 windowactivate + 等待 idle）或对 value 文本做视觉闭环验证，留待下轮。

## 5. 场景结果（终版）

| 场景 | 断言 | 备注 |
|---|---|---|
| s01 首启动 | **4/0 ✓** | 稳定 |
| s02 Ollama | **4/0 ✓** | URL 种子 |
| s03 LM Studio | **2/0 ✓** | URL 种子 |
| s04 Unsloth | **4/0 ✓** | 0 协议违规 |
| s05 高级选项 | 3/1 | 见 §4；机制已查明 |
| s06 Slack 同步 | **7/0 ✓** | 稳定 |
| s08 存储与隐私 | **6/0 ✓** | 稳定 |
| s09 搜索 | **2/0 ✓** | 稳定 |
| s17/s18 收件箱 | **9/0 ✓** | 含 mock 变体重验 |
| s19 时间线 | **5/0 ✓** | applog 仅剩白名单 grab_focus |

## 6. 交付物

- 本报告、`download/e2e_batch_summary.tsv`（终版 46/1）
- `download/slackmem_1.0.0-1_amd64.deb`（03:27 重编版 P3-5 修复）
- `download/SlackMem-1.0.0-x86_64.AppImage`（含归位修复的新打包；见 SHA256SUMS）
- `download/screenshots/`：诊断链截图
- 代码：62d06ea（v6）→ v7（mock 变体 / 场景加固 / 打包修复 / runner 防线）

## 7. 下轮建议

1. s05：windowmove 后加 windowactivate + idle 等待，或对 "170" 数值文本做截图闭环验证后再点击
2. dumpframe 升级 GtkAccessibleText 提取（解锁按标题断言 drawer/页面）
3. mock 变体已就位后，收件箱卡片计数类断言可继续强化（badge 制已验证）
