//! Presentation-only language preference. Protocol messages and decode rows stay unchanged.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Auto,
    English,
    Chinese,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::Auto, Self::English, Self::Chinese];

    pub fn parse(value: &str) -> Self {
        match value {
            "en" => Self::English,
            "zh" => Self::Chinese,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::English => "en",
            Self::Chinese => "zh",
        }
    }

    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Auto => locale.text("Automatic (System)"),
            Self::English => "English",
            Self::Chinese => "中文",
        }
    }

    pub fn resolve_system(self) -> Locale {
        if self == Self::Auto {
            self.resolve(sys_locale::get_locale().as_deref())
        } else {
            self.resolve(None)
        }
    }

    fn resolve(self, system_locale: Option<&str>) -> Locale {
        match self {
            Self::English => Locale::English,
            Self::Chinese => Locale::Chinese,
            Self::Auto => {
                let language = system_locale
                    .unwrap_or("")
                    .split(['-', '_', '.', '@'])
                    .next()
                    .unwrap_or("");
                if language.eq_ignore_ascii_case("zh") {
                    Locale::Chinese
                } else {
                    Locale::English
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    English,
    Chinese,
}

impl Locale {
    /// Unknown text (e.g. an operating-system error) remains available verbatim.
    pub fn text(self, english: &str) -> &str {
        if self == Self::English {
            return english;
        }
        match english {
            "About" => "关于",
            "Settings" => "设置",
            "Settings…" => "设置…",
            "Mode" => "解码模式",
            "Recover weak, overlapping and fading FT4 signals and compensate for linear and curved frequency drift." => "尝试恢复弱信号、频谱重叠和衰落的 FT4 信号，并补偿线性与非线性频漂。",
            "Profile" => "解码方案",
            "Display" => "显示",
            "Language" => "语言",
            "Developer Mode" => "开发者模式",
            "Collect Debug Information" => "搜集调试信息",
            "Save Debug Information" => "保存调试信息",
            "Open Debug Information Folder" => "打开调试信息目录",
            "Debug information saved" => "调试信息已保存",
            "Unable to save debug information" => "无法保存调试信息",
            "Unable to open debug information folder" => "无法打开调试信息目录",
            "Quit" => "退出",
            "Automatic (System)" => "自动（跟随系统）",
            "General" => "通用",
            "My Station" => "本站信息",
            "Calibrate system time" => "校准系统时间",
            "Calibrate now" => "立即校准",
            "Calibrating…" => "校准中…",
            "Verification unavailable" => "复测未收到有效响应",
            "Remaining offset" => "复测偏差",
            "System time calibrated" => "系统时间已校准",
            "System time is within tolerance" => "系统时间已在允许范围内",
            "Measured offset" => "测得偏差",
            "No valid NTP response" => "校准失败，未收到有效 NTP 响应",
            "Time calibration cancelled" => "已取消时间校准",
            "Unable to set system time" => "无法设置系统时间",
            "Audio" => "音频",
            "Decode" => "解码",
            "Frequency" => "频率",
            "Output" => "输出",
            "Compare" => "对比",
            "Advanced" => "高级",
            "Check for updates" => "检查更新",
            "Current version" => "当前版本",
            "Latest stable version" => "最新正式版",
            "Check now" => "立即检查",
            "Checking…" => "正在检查…",
            "A new version is available." => "有可用的新版本，",
            "You have the latest stable version." => "已是最新正式版。",
            "Your version is newer than the latest stable release." => "当前版本高于最新正式版。",
            "The check timed out. Try again." => "检查超时，请重试。",
            "Could not reach ft8.rs. Check your connection and try again." => "无法连接 ft8.rs，请检查网络后重试。",
            "Invalid release information. Try again later." => "版本信息无效，请稍后重试。",
            "Could not complete the update check. Try again." => "未能完成更新检查，请重试。",
            "Download" => "去下载",
            "Callsign" => "呼号",
            "Grid" => "网格",
            "RX" => "接收频率",
            "Drag to adjust the receive frequency, or click to type." => "拖动调整接收频率，或点击输入。",
            "Stop monitoring" => "停止监听",
            "Start monitoring" => "开始监听",
            "Input device" => "输入设备",
            "Default" => "系统默认",
            "Channel" => "声道",
            "Mono" => "单声道",
            "Left" => "左声道",
            "Right" => "右声道",
            "Mix (average)" => "混合（取平均）",
            "Input level" => "输入电平",
            " (near clipping)" => "（接近削波）",
            "silent (−inf dBFS)" => "静音（−inf dBFS）",
            "— (start monitoring)" => "—（请开始监听）",
            "Mono requests one channel; if unavailable, uses channel 1." => "单声道优先请求一个声道；不可用时使用声道 1。",
            "Mix averages all channels and can cancel opposite-phase audio." => "混合模式取所有声道的平均值，反相信号可能互相抵消。",
            "Controls both JTDX paths in Hybrid." => "控制 Hybrid 中的两条 JTDX 路径。",
            "Exp. decoder" => "实验解码器",
            "Callsign check" => "呼号校验",
            "cty.dat missing or invalid" => "cty.dat 缺失或损坏",
            "FT8 and FT4 Hybrid share this callsign format and prefix check. It may hide some special callsigns." => "FT8 和 FT4 的 Hybrid 共用此开关。校验呼号格式和前缀时，可能过滤部分特殊呼号。",
            "Neural network" => "神经网络（NN）",
            "Model source" => "模型来源",
            "Download models" => "下载模型",
            "Downloading…" => "正在下载…",
            "Download missing or damaged files from GitHub (up to 10.73 MB) and verify them." => "从 GitHub 下载缺失或损坏的文件（最多 10.73 MB）并校验。",
            "Repair models" => "修复模型",
            "Screener missing or damaged" => "筛选模型缺失或损坏",
            "Download failed. Check your connection to GitHub and retry." => "下载失败，请检查与 GitHub 的连接后重试。",
            "Downloaded model failed verification. Retry the download." => "下载的模型校验失败，请重新下载。",
            "Cannot save the models. Check folder permissions and free space." => "无法保存模型，请检查目录权限和剩余磁盘空间。",
            "Download interrupted. Please retry." => "下载中断，请重试。",
            "FT8 messages first decoded by the neural network are marked NN." => "由神经网络首先解出的 FT8 消息标记为 NN。",
            "ft8-nn v5 verified" => "ft8-nn v5 模型校验通过",
            "Expected the original ft8-nn v5 ft8nn.onnx." => "模型不匹配，请修复模型。",
            "Model file missing or unreadable." => "找不到模型或无法读取，请重新下载。",
            "Low (Hz)" => "下限（Hz）",
            "High (Hz)" => "上限（Hz）",
            "UDP reports" => "UDP 上报",
            "Host" => "主机",
            "Port" => "端口",
            "Listen to UDP" => "监听 UDP",
            "Match ± Hz" => "匹配容差（± Hz）",
            "Merges WSJT-X decodes with the local ones to compare sensitivity." => "合并 WSJT-X 与本地解码结果以对比灵敏度。",
            "Color shows the source:" => "颜色表示来源：",
            "only WSJT-X" => "仅 WSJT-X",
            "only ft8.rs" => "仅 ft8.rs",
            "both decoders" => "两者均解出",
            "Hide <...> calls" => "隐藏 <...> 呼号",
            "Hide contest messages" => "隐藏竞赛消息",
            "Hide telemetry" => "隐藏遥测",
            "Decoder changes take effect at the next slot." => "解码设置将在下一个时隙生效。",
            "DX information" => "DX 信息",
            "Last decode" => "上次解码",
            "Confidence" => "可信度",
            "Clear list" => "清空列表",
            "No data yet" => "暂无数据",
            "Target" => "目标",
            "Focus frequencies (Hz)" => "重点频率（Hz）",
            "Target TX slot" => "对方发射时隙",
            "Even" => "偶数",
            "Odd" => "奇数",
            " (user)" => "（手动设置）",
            " (decoded)" => "（解码获得）",
            "Switch DX target" => "切换 DX 目标",
            "This clears the collected DX information." => "这会清除已收集的 DX 信息。",
            "Audio monitoring stopped" => "音频监听已停止",
            "Audio input was interrupted. Check the receiver or audio device, then start monitoring again." => {
                "音频输入已中断。请检查接收机或音频设备，恢复后可重新开始监听。"
            }
            "OK" => "确定",
            "Cancel" => "取消",
            "Switch" => "切换",
            "Audio discontinuity reports" => "音频不连续报告",
            "monitoring continues" => "监听继续",
            "Frequency range must contain numbers" => "频率范围必须为数字",
            "Frequency range must satisfy 0 ≤ Low < High ≤ 5000 Hz" => "频率范围必须满足 0 ≤ 下限 < 上限 ≤ 5000 Hz",
            "RX frequency must be a number" => "接收频率必须为数字",
            "RX frequency must be finite and between 0 and 5000 Hz" => "接收频率必须为 0 至 5000 Hz 之间的有限数值",
            "UDP port must be an integer from 1 to 65535" => "UDP 端口必须为 1 至 65535 的整数",
            "UDP report host is required" => "请填写 UDP 上报主机",
            "UDP listen host is required" => "请填写 UDP 监听主机",
            "DX requires a target callsign." => "DX 解码方案需要目标呼号。",
            _ => english,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_system_language_with_an_english_fallback() {
        for tag in [
            "zh",
            "zh-CN",
            "zh-Hans-CN",
            "zh-Hant-TW",
            "zh_HK.UTF-8",
            "ZH-cn",
        ] {
            assert_eq!(Language::Auto.resolve(Some(tag)), Locale::Chinese, "{tag}");
        }
        for tag in [
            None,
            Some(""),
            Some("en-US"),
            Some("ja-JP"),
            Some("C"),
            Some("zhx"),
        ] {
            assert_eq!(Language::Auto.resolve(tag), Locale::English);
            assert_eq!(Language::Chinese.resolve(tag), Locale::Chinese);
        }
        assert_eq!(Language::English.resolve(Some("zh-CN")), Locale::English);
    }

    #[test]
    fn persisted_choices_round_trip_and_old_settings_default_to_auto() {
        for language in Language::ALL {
            assert_eq!(Language::parse(language.as_str()), language);
        }
        for value in ["", "unknown", "auto"] {
            assert_eq!(Language::parse(value), Language::Auto);
        }
    }
}
