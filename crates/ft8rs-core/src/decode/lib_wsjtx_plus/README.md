# WSJT-X+ 接收架构与维护边界

ft8rs 库用 `DecodeProfile::WsjtxPlus` 选择增强接收路径。
[会话分派](../../stream/profile.rs)先区分模式。FT8 使用 Plus 自有接收链路，
FT4 在原版 WSJT-X 解码之后增加一次窗口重试。Hybrid 也能调用这两种能力。

## FT8

每个 [Plus 会话](session.rs)维护自己的呼号哈希、AP 历史和时隙状态。
[模块入口](mod.rs)区分 Plus 自有的 FFT、BP、OSD 以及复用的协议与 CRC 函数。

1. N41 处理早期音频并回调已解消息，N47 进行相减准备，N50 完成全时隙搜索、
   AP 和补充恢复。[主搜索](ft8_decode.rs)负责组织
   [同步](ft8/sync8.rs)、[候选解调](ft8/ft8b.rs)、
   [纠错](ft8/decode174_91.rs)和[相减](ft8/subtractft8.rs)。
2. 兼容恢复 `PlusCompatibility`（显示为 `Pc`）在既有条件允许时尝试
   [旧 RR73 模板](compatibility.rs)、A7/A8 兼容假设和
   [目标附近的 RR73 搜索](ft8/rr73_metrics.rs)。当前协议的 RR73
   字段为 32403，历史网格编码 32373 只用于接收兼容。
3. 候选重试 `CandidateRetry`（显示为 `Pr`）利用末轮候选和相应频谱，
   包括局部重搜、[自适应重试](ft8/adaptive.rs)和受 AP 条件限制的
   [弱 CQ 恢复](ft8/cq_retry.rs)。入口还检查深度、竞赛配置、重复搜索标志、
   音频长度和剩余时间。

`StreamDecodeConfig` 的两个 Plus 开关默认开启。
`wsjtx_plus_compatibility` 控制兼容恢复，`wsjtx_plus_candidate_retry`
控制候选重试。[Hybrid 构造主路](../hybrid/mod.rs)时，普通 Hybrid
保持兼容恢复开启，启用 exp 时才按兼容开关决定。独立 Plus 的
`new_standalone` 在开启重试时还分配较早的 A7 历史和
[同奇偶时隙重复码字历史](ft8/repeat_retry.rs)。Hybrid 主路使用单独的构造与收尾流程。

## FT4

[FT4 会话](../../stream/ft4.rs)在原版搜索前复制 WSJT-X 呼号簿，
先交付基础结果，再按 `wsjtx_plus_candidate_retry` 和传入的截止时间决定
是否调用[窗口重试](ft4.rs)。FT4 使用完整时隙入口，跳过 FT8 的 N41/N47
处理和上述 FT8 兼容模板。

- 12 kHz 下，输入最多取本时隙的 90,000 个样本。长度超过 72,576 时，
  在临时 WSJT-X 会话中解码最后 72,576 个样本。
- 回调前把窗口偏移换算为秒并加回 DT。完整 7.5 秒时隙的偏移为
  17,424 个样本，即 1.452 秒。重试结果标记为 `CandidateRetry`。
- FT4 按本时隙首次出现的消息正文去重。额外的小偏移重试和跨路径相减
  由 [Hybrid](../hybrid/ft4.rs) 负责。频漂补偿和独立相干搜索归
  [exp](../experiment/README.md) 管理。

## 维护规则

- 新增搜索只修改 Plus 自身的实现。保留原版的算术顺序、阈值、候选顺序和 AP 调度。
- 保持基础回调和已有代表结果。恢复行携带来源，不能充当独立确认，也不能写回
  原版呼号簿或 AP 记忆。显示后缀不进入消息正文。
- Hybrid 的 FT8 主路在基础和兼容回调结束时先发出阶段完成事件，再进行候选重试。
  保留该交接点，避免后续工作阻塞已就绪的结果。
