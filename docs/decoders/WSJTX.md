# WSJT-X 原版接收

`--profile wsjtx` 是 ft8.rs 的默认方案。模式决定接收窗口和启用的原版算法。
要复查某条增强结果，先在相同模式、频段和上下文下观察这一独立路径。

| 场景 | 推荐入口 | 交付方式 |
|---|---|---|
| 单独接收 FT8，输入可为其他采样率 | [ft8rs::wsjtx::Decoder](../../crates/ft8rs-core/README.md#ft8-facade-methods) | 完整 15 秒，按非空阶段批量回调 |
| 在同一程序中选择多个方案或模式 | [ProfileStreamDecodeSession](../../crates/ft8rs-core/src/stream/profile.rs) | 按 12 kHz 时隙输入，逐条回调 |
| 接收 FT4 | [FT4 调用示例](../../crates/ft8rs-core/README.md#ft4-stream-decoding) | 输入完整 7.5 秒，原版搜索使用前 72,576 个样本 |

## 结果解释

FT8 保留跨槽的呼号哈希和 AP（先验辅助）记忆。切换频段或输入不连续时重置会话。
FT4 有自己的同步、掩码和解码轮次。不能用 FT8 的 A7 历史或早解次数推断 FT4 的行为。
即使没有配置呼号，启用 AP 时也可能有后续搜索。

核对原版行为时按模式比较消息正文、顺序、SNR、频率和 DT。晚到的 FT4 信号可能超出
原版窗口。需要额外窗口时可用 [WSJT-X+](WSJTX_PLUS.md)，保留原版作为独立对照。

[源码维护规范与上游版本](../../crates/ft8rs-core/src/decode/lib_wsjtx/README.md) · [方案总览](README.md)
