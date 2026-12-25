#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.as_str())]
pub enum SignInRejection {
    UnknownAccount,
    NotActive,
    NoPasskey,
    CeremonyMissing,
    PasskeyInvalid,
    PasskeyRemoved,
    CounterRegressed,
}

impl SignInRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownAccount => "unknown_account",
            Self::NotActive => "not_active",
            Self::NoPasskey => "no_passkey",
            Self::CeremonyMissing => "ceremony_missing",
            Self::PasskeyInvalid => "passkey_invalid",
            Self::PasskeyRemoved => "passkey_removed",
            Self::CounterRegressed => "counter_regressed",
        }
    }
}
