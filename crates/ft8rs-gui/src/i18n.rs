//! Language selection, native menus and messages produced by Rust.
//! The WebView translates its own controls. Protocol and decode text stay unchanged.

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
            "Profile" => "解码方案",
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
            "Calibrating…" => "校准中…",
            "Verification unavailable" => "复测未收到有效响应",
            "Remaining offset" => "复测偏差",
            "System time calibrated" => "系统时间已校准",
            "System time is within tolerance" => "系统时间已在允许范围内",
            "Measured offset" => "测得偏差",
            "No valid NTP response" => "校准失败，未收到有效 NTP 响应",
            "Time calibration cancelled" => "已取消时间校准",
            "Unable to set system time" => "无法设置系统时间",
            "Download failed. Check your connection to GitHub and retry." => {
                "下载失败，请检查与 GitHub 的连接后重试。"
            }
            "Downloaded model failed verification. Retry the download." => {
                "下载的模型校验失败，请重新下载。"
            }
            "Cannot save the models. Check folder permissions and free space." => {
                "无法保存模型，请检查目录权限和剩余磁盘空间。"
            }
            "Download interrupted. Please retry." => "下载中断，请重试。",
            "Expected the original ft8-nn v5 ft8nn.onnx." => "模型不匹配，请修复模型。",
            "Model file missing or unreadable." => "找不到模型或无法读取，请重新下载。",
            "Frequency range must contain numbers" => "频率范围必须为数字",
            "Frequency range must satisfy 0 ≤ Low < High ≤ 5000 Hz" => {
                "频率范围必须满足 0 ≤ 下限 < 上限 ≤ 5000 Hz"
            }
            "RX frequency must be a number" => "接收频率必须为数字",
            "RX frequency must be finite and between 0 and 5000 Hz" => {
                "接收频率必须为 0 至 5000 Hz 之间的有限数值"
            }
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
