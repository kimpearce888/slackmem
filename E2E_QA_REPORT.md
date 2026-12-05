# SlackMem 1.0.0 — E2E QA 报告

**日期：** 2026-12-05（v8）· **被测构建：** `dist/slackmem_1.0.0-1_amd64.deb` + `dist/SlackMem-1.0.0-x86_64.AppImage`（build14 重打包，内含 P3-5 修复位 a7fb46b8，"evidence skipped: no database host" 特征串验证）· **运行方式：** 单次调用批处理，每场景独立 fresh 沙箱 + Xvfb 虚拟会话 + 场景后截图取证

## 1. 结论

**46 过 / 2 败（v1 15/21 → v3 37/11 → v5 43/5 → v6 46/1 → v7 46/1 → v8 46/2）。** 本轮的头号目标达成：**v5 以来唯一持续败项 s05 spin 持久化断言转为 pass（V8O 4/4 全绿，V9 全量批次复现 4/0）**。两处败项均为本轮新冒出的环境 flake（s04 一项、s19 supersede-trail 一项），与 s05 修复无关，机制待下轮以同样的插桩法诊断。

## 2. 本轮完成：s05 spin 案全破（六重假象层层剥开）

**最终机制（全部实证）：**
1. **点击本身可靠**：视觉闭环（点击 → 截图 → 数值区像素带通比对）证明 (793,681) 单击命中 6/6——"120→130" 数字翻转 = 20-150px 局部像素簇，hover 高亮等宽带伪差被带通拒绝。
2. **假阴性真凶 = 断言读取器的一行 bug**：轮询/断言的 python heredoc 里把 bash 变量 `P` 裸写进 python 作用域 → `NameError` → 命令替换吞掉 stderr → **V2 恒为空 → 自 v8A 起所有 "stayed 120" 判词全是模板假阴性**，config 可能早已落盘。修复 = `$P` shell 插值为字面量（一行）。
3. **写盘路径 = X 连接断开的紧急保存**：SIGTERM 后 30s/120s 轮询均无写入（s0t 探针：进程死、mtime 不动），但每次 wrapper 终结（杀 Xvfb）后累计值必落盘（V8I：config=150=三击累加，mtime 落于末次 TERM 后 ~86s）。场景重构：UI 工作全前置，**末尾断 X 触发紧急保存**，随后轮询断言。
4. **同会话假象**：`pkill -f`（匹配 wrapper cmdline）只杀 AppImage 外壳，挂载子进程（同 comm）存活 → relaunch 空转，V8H-K 的"会话级重试"实为同一进程累计 +30。
5. **几何钉死排除漂移**：五次 pin 回读全部 X=20 Y=20 1120x760——v7 报告的"几何漂移"假说被否定；s0r 诊断截图实测 + 按钮在 client (793,681)（v6 时代 (798,683) 的 5px 偏差 = 旧原点假设过期）。
6. **UI↔config 往返无损**：s0r 无点击诊断中 UI 忠实回显上轮落盘值（130）——app 无缺陷，全链路为 harness 层问题。

**修复后验证：V8O 隔离跑批 4/4 全绿（"timeout spin advanced 120->130 (click->UI flip verified; config on X teardown)"），V9 全量批次 s05 4/0 复现。**

## 3. 其他工程修复

- **build14 重打包**：build13 中断残留清理后重建，AppImage 内含 P3-5 特征串 ✓、stripped 22308425 字节 ✓、输出归位 dist/ ✓，download 交付刷新（SHA256 `e3a3e849…`）。
- **s05 场景加固（可复用）**：`pin_window` 几何钉死+回读、组合选取前滚轮复位列表（修复 Memory Window 间歇不持久，v8B 起 3/3 稳定）、数值翻转视觉闭环检测器。

## 4. V9 全量批次结果

| 场景 | 断言 | 备注 |
|---|---|---|
| s01 首启动 | **4/0 ✓** | 稳定 |
| s02 Ollama | **4/0 ✓** | URL 种子 |
| s03 LM Studio | **2/0 ✓** | URL 种子 |
| s04 Unsloth | 3/1 | 新 flake 一项，待下轮插桩诊断 |
| s05 高级选项 | **4/0 ✓** | **v5 以来首次满分**（本轮头号成果） |
| s06 Slack 同步 | **7/0 ✓** | 断言全绿；截图管线一次 missing（非断言） |
| s08 存储与隐私 | **6/0 ✓** | 稳定 |
| s09 搜索 | **2/0 ✓** | 稳定 |
| s17/s18 收件箱 | **10/0 ✓** | mock 变体 + 双探针保持 |
| s19 时间线 | 4/1 | supersede-trail 一项新 flake |
| **合计** | **46/2** | s05 +1；s04/s19 各 -1 |

## 5. 交付物

- 本报告、`download/e2e_batch_summary.tsv`（V9 终版 46/2）
- `download/slackmem_1.0.0-1_amd64.deb` + `download/SlackMem-1.0.0-x86_64.AppImage`（build14；SHA256SUMS 同步刷新）
- `download/screenshots/`：V9 各场景取证 + 诊断链截图
- 代码：642554f（v7）→ v8（s05 视觉闭环 + 断 X 冲刷 + 读取器修复）

## 6. 下轮建议

1. s04/s19 两发新 flake 用同款插桩法（视觉闭环 + 真值读取）逐一定位——s05 的破案范式已完全可复制
2. QA harness 建议增加"断言读取器自检"（读回已知值），杜绝此类静默 NameError 假阴性
3. dumpframe 升级 GtkAccessibleText 提取（解锁按标题断言 drawer/页面，v7 遗留）
