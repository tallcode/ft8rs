# FT8 与 FT4 解码架构

ft8rs 库把接收模式和解码方案分开选择。[DecodeMode](../../crates/ft8rs-core/src/stream/mode.rs)
决定 UTC 时隙长度，[ProfileStreamDecodeSession](../../crates/ft8rs-core/src/stream/profile.rs)
按模式分派到接收会话。ft8.rs 应用及其命令行工具共用这套入口。默认值为 FT8 和 WSJT-X。

## 从解码方案找到实现

方案页说明配置、行为差异和如何解释结果。源码旁的 README 记录维护边界和具体函数入口。

| 方案 | FT8 | FT4 | 维护规范 |
|---|---|---|---|
| [WSJT-X](WSJTX.md) | 经典分阶段接收 | 6.048 秒原版窗口 | [lib_wsjtx](../../crates/ft8rs-core/src/decode/lib_wsjtx/README.md) |
| [JTDX](JTDX.md) | 独立搜索与历史，支持逻辑频段划分 | 6.144 秒原版窗口，独立时间偏移状态 | [lib_jtdx](../../crates/ft8rs-core/src/decode/lib_jtdx/README.md) |
| [WSJT-X+](WSJTX_PLUS.md) | 兼容恢复和候选重试 | 原版结果加末窗重试 | [lib_wsjtx_plus](../../crates/ft8rs-core/src/decode/lib_wsjtx_plus/README.md) |
| [Hybrid](HYBRID.md) | 统一候选池与分阶段接收，可选双路 NN | 槽内候选池、三路原版接收和有序并行恢复 | [hybrid](../../crates/ft8rs-core/src/decode/hybrid/README.md) |
| [FT4 Hybrid + exp](HYBRID_EXP.md) | 不提供独立开关 | 可选相干搜索、频漂跟踪与跨路径弱信号补解，默认关闭 | [experiment](../../crates/ft8rs-core/src/decode/experiment/README.md) |
| [Hybrid 的 NN 补解](HYBRID.md#可选的-nn-补解) | 自研与整槽接收路径、私有相消和历史辅助 | 不加载模型 | [神经网络接收分支](../../crates/ft8rs-core/src/decode/experiment/README.md#neural-receiver) |
| [DX](DX.md) | 围绕目标呼号组织监听和恢复 | 不支持 | [dx](../../crates/ft8rs-core/src/decode/dx/README.md) |

## 从 PCM 到回调

1. [文件输入](../../crates/ft8rs-core/src/input/file.rs)和[实时采集](../../crates/ft8rs-engine/src/soundcard/slots.rs)提供单声道音频。解码入口使用 12 kHz。完整 FT8 时隙为 15 秒、180,000 个样本，FT4 为 7.5 秒、90,000 个样本。
2. FT8 的渐进式路径可在 N41 提前交付，N47 准备相减，N50 完成搜索。DX 在 N41 接收 Hybrid 早解，在 N47 准备目标搜索，原监听与补充搜索在 N50 运行。独立 JTDX 在末阶段处理。FT4 实时采集满 6 秒后用空的 N41 事件建立时隙状态，在边界把实际音频交给 N50。该事件不会触发 FT8 早解。
3. [FT4 会话](../../crates/ft8rs-core/src/stream/ft4.rs)按方案分派接收。[FT4 Hybrid](HYBRID.md#ft4) 在 N50 组织各阶段，候选与临时音频只在本槽有效，三路原版接收状态由各自的会话保存。接收窗口长度与 UTC 周期不同，移动窗口的 DT 要换算回时隙起点。按 7.5 秒推进时保留半秒，例如 `235952.5` 的下一槽是次日 `000000`。
4. FT8 和 FT4 Hybrid 共用默认关闭的[呼号校验](HYBRID.md#呼号校验)开关。开启后，在交付层先校验，再去重。
5. 逐条交付已就绪消息，再报告时隙完成。来源和测量值与消息正文分开。更换模式时保留开关设置并重建会话，不跨模式迁移接收历史或呼号记忆。

## 实时与离线

| 限制 | FT8 | FT4 |
|---|---|---|
| 实时工作预算 | 10 秒 | 5 秒 |
| GUI 末阶段给 Plus、Hybrid 与 DX 预留的收尾时间 | 250 毫秒 | 500 毫秒 |
| 没有新音频时的等待上限 | 23 秒 | 15.5 秒 |

[预算定义](../../crates/ft8rs-engine/src/soundcard.rs)与[子进程监督](../../crates/ft8rs-engine/src/worker.rs)
分开管理。GUI 同时检查本槽累计工作时间和当前阶段从提交起的时限。过期后保留已显示结果，
终止子进程并在下一槽重建会话。[命令行监听](../../crates/ft8rs-engine/src/soundcard/monitor.rs)
在 FT4 和 FT8 DX 对排队与追加搜索设置时限，已运行的原版调用可以晚于时限结束。文件解码不套用实时看门狗。
显示时效与全部后台工作完成时间分别评估。

## 维护分工

- 原版对齐变更独立核对上游行为。增强方案不得修改原版数学运算、阈值、候选顺序或 AP 调度。
- 延伸 Plus 自身搜索、解调与恢复的工作归 Plus。Hybrid 和 DX 只负责调用既有能力、选择任务、管理状态和交付结果。Hybrid 的补充接收算法归 experiment 模块，FT8 可选 NN，FT4 可选实验解码器。
- 各路会话独立持有可变状态。恢复使用隔离状态和音频副本，不回灌原版 AP、哈希或呼号记忆。未知来源保持未知。同族路径、重复重试及恢复结果不能制造独立确认。
- 保留旧消息，单独报告丢失、新增、错误和未确认结果。新能力先验证再接入，更新对应模块说明、方案页和回归覆盖。详见[解码变更审查](../DEVELOPMENT.md#decoder-change-review)。

[文档索引](../README.md) · [应用使用说明](../USAGE.md) · [库的调用示例](../../crates/ft8rs-core/README.md)
