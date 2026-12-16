//! UTC cadence, independent of the receiver profile.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DecodeMode {
    #[default]
    Ft8,
    Ft4,
}

impl DecodeMode {
    pub fn supports(self, profile: super::DecodeProfile) -> bool {
        self == Self::Ft8 || profile != super::DecodeProfile::Dx
    }

    pub const fn slot_ms(self) -> i64 {
        match self {
            Self::Ft8 => 15_000,
            Self::Ft4 => 7_500,
        }
    }
    pub const fn samples_12k(self) -> usize {
        self.slot_ms() as usize * 12
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ft8 => "FT8",
            Self::Ft4 => "FT4",
        }
    }
}

impl std::str::FromStr for DecodeMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_uppercase().as_str() {
            "FT8" => Ok(Self::Ft8),
            "FT4" => Ok(Self::Ft4),
            _ => Err(format!("unknown mode '{value}', expected ft8 or ft4")),
        }
    }
}
