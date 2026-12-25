use std::fmt;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::AccountStatus;

pub const CODE_LIFETIME_MS: i32 = 600_000;
/// The operator reads the initial code from a Secret, possibly long before the address is reachable.
pub const INITIAL_CODE_LIFETIME_MS: i32 = 86_400_000;
pub const MAX_DENIED_ATTEMPTS: i16 = 5;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SYMBOLS: usize = 16;
const GROUP: usize = 4;
const MAX_INPUT_LEN: usize = 64;
const HASH_LABEL: &[u8] = b"kauth-enrollment-code-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollmentPurpose {
    Activation,
    Recovery,
}

impl EnrollmentPurpose {
    pub fn expected(activated_before: bool) -> Self {
        if activated_before {
            Self::Recovery
        } else {
            Self::Activation
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "activation" => Some(Self::Activation),
            "recovery" => Some(Self::Recovery),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Activation => "activation",
            Self::Recovery => "recovery",
        }
    }
}

/// Holds the canonical symbols, without separators.
#[derive(Clone)]
pub struct EnrollmentCode(String);

impl EnrollmentCode {
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes[6..])?;
        let bits = u128::from_be_bytes(bytes);
        let symbols = (0..SYMBOLS)
            .rev()
            .map(|i| char::from(ALPHABET[(bits >> (i * 5)) as usize & 31]));
        Ok(Self(symbols.collect()))
    }

    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() > MAX_INPUT_LEN {
            return None;
        }
        let symbols = raw
            .chars()
            .filter(|c| !matches!(c, ' ' | '-'))
            .map(|c| match c.to_ascii_uppercase() {
                'O' => Some('0'),
                'I' | 'L' => Some('1'),
                c => u8::try_from(c)
                    .ok()
                    .filter(|b| ALPHABET.contains(b))
                    .map(char::from),
            })
            .collect::<Option<String>>()?;
        (symbols.len() == SYMBOLS).then_some(Self(symbols))
    }

    pub fn expose(&self) -> String {
        let mut shown = String::with_capacity(SYMBOLS + SYMBOLS / GROUP);
        for (i, symbol) in self.0.chars().enumerate() {
            if i > 0 && i % GROUP == 0 {
                shown.push('-');
            }
            shown.push(symbol);
        }
        shown
    }

    pub fn hash(&self, code_id: Uuid, account_id: Uuid, purpose: EnrollmentPurpose) -> [u8; 32] {
        Sha256::new()
            .chain_update(HASH_LABEL)
            .chain_update(code_id.as_bytes())
            .chain_update(account_id.as_bytes())
            .chain_update(purpose.as_str())
            .chain_update(&self.0)
            .finalize()
            .into()
    }
}

impl fmt::Debug for EnrollmentCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{}", self.as_str())]
pub enum EnrollmentRejection {
    UnknownAccount,
    NoCode,
    WrongCode,
    AttemptsExhausted,
    Consumed,
    Expired,
    Superseded,
    PurposeMismatch,
    NotPending,
    CeremonyMissing,
    PasskeyInvalid,
    CredentialInUse,
}

impl EnrollmentRejection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownAccount => "unknown_account",
            Self::NoCode => "no_code",
            Self::WrongCode => "wrong_code",
            Self::AttemptsExhausted => "attempts_exhausted",
            Self::Consumed => "consumed",
            Self::Expired => "expired",
            Self::Superseded => "superseded",
            Self::PurposeMismatch => "purpose_mismatch",
            Self::NotPending => "not_pending",
            Self::CeremonyMissing => "ceremony_missing",
            Self::PasskeyInvalid => "passkey_invalid",
            Self::CredentialInUse => "credential_in_use",
        }
    }
}

#[derive(Debug, Clone)]
pub struct EnrollmentCodeRecord {
    pub account_id: Uuid,
    pub code_id: Uuid,
    pub purpose: EnrollmentPurpose,
    pub code_hash: Vec<u8>,
    pub age_ms: i64,
    pub lifetime_ms: i32,
    pub denied_attempts: i16,
    pub consumed: bool,
}

impl EnrollmentCodeRecord {
    /// Returns the remaining life in milliseconds.
    pub fn check(
        &self,
        code: &EnrollmentCode,
        status: AccountStatus,
        expected: EnrollmentPurpose,
    ) -> Result<i64, EnrollmentRejection> {
        use EnrollmentRejection as R;
        self.check_attempts()?;
        if code.hash(self.code_id, self.account_id, self.purpose)[..] != self.code_hash[..] {
            return Err(R::WrongCode);
        }
        self.check_state(status, expected)
    }

    /// Re-check for a ceremony opened with `code_id`, after its verification.
    pub fn check_ceremony(
        &self,
        code_id: Uuid,
        status: AccountStatus,
        expected: EnrollmentPurpose,
    ) -> Result<i64, EnrollmentRejection> {
        self.check_attempts()?;
        if self.code_id != code_id {
            return Err(EnrollmentRejection::Superseded);
        }
        self.check_state(status, expected)
    }

    fn check_attempts(&self) -> Result<(), EnrollmentRejection> {
        if self.denied_attempts >= MAX_DENIED_ATTEMPTS {
            return Err(EnrollmentRejection::AttemptsExhausted);
        }
        Ok(())
    }

    fn check_state(
        &self,
        status: AccountStatus,
        expected: EnrollmentPurpose,
    ) -> Result<i64, EnrollmentRejection> {
        use EnrollmentRejection as R;
        if self.consumed {
            return Err(R::Consumed);
        }
        if status != AccountStatus::Pending {
            return Err(R::NotPending);
        }
        if self.purpose != expected {
            return Err(R::PurposeMismatch);
        }
        let lifetime = i64::from(self.lifetime_ms);
        if !(0..lifetime).contains(&self.age_ms) {
            return Err(R::Expired);
        }
        Ok(lifetime - self.age_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "0123-4567-89AB-CDEF";

    fn code() -> EnrollmentCode {
        EnrollmentCode::parse(CODE).unwrap()
    }

    fn record(purpose: EnrollmentPurpose) -> EnrollmentCodeRecord {
        let (account_id, code_id) = (Uuid::from_u128(1), Uuid::from_u128(2));
        EnrollmentCodeRecord {
            account_id,
            code_id,
            purpose,
            code_hash: code().hash(code_id, account_id, purpose).to_vec(),
            age_ms: 0,
            lifetime_ms: CODE_LIFETIME_MS,
            denied_attempts: 0,
            consumed: false,
        }
    }

    fn check(record: &EnrollmentCodeRecord) -> Result<i64, EnrollmentRejection> {
        record.check(
            &code(),
            AccountStatus::Pending,
            EnrollmentPurpose::Activation,
        )
    }

    #[test]
    fn parse_is_lenient_about_case_separators_and_lookalikes() {
        let parsed = EnrollmentCode::parse("olI3 4567 89ab cdef").unwrap();
        assert_eq!(parsed.expose(), "0113-4567-89AB-CDEF");
        for bad in [
            "",
            "0123-4567-89AB-CDE",
            "0123-4567-89AB-CDEFG",
            "U123-4567-89AB-CDEF",
        ] {
            assert!(EnrollmentCode::parse(bad).is_none(), "{bad}");
        }
        assert!(EnrollmentCode::parse(&format!("{CODE}{}", " ".repeat(64))).is_none());
    }

    #[test]
    fn generated_codes_round_trip_and_differ() {
        let first = EnrollmentCode::generate().unwrap();
        let second = EnrollmentCode::generate().unwrap();
        assert_eq!(first.expose().len(), 19);
        assert_ne!(first.expose(), second.expose());
        assert_eq!(
            EnrollmentCode::parse(&first.expose()).unwrap().expose(),
            first.expose()
        );
    }

    #[test]
    fn debug_is_redacted() {
        assert_eq!(format!("{:?}", code()), "[redacted]");
    }

    #[test]
    fn expires_at_exactly_the_lifetime() {
        let mut record = record(EnrollmentPurpose::Activation);
        record.age_ms = 599_999;
        assert_eq!(check(&record), Ok(1));
        for age in [600_000, -1] {
            record.age_ms = age;
            assert_eq!(check(&record), Err(EnrollmentRejection::Expired), "{age}");
        }
        record.lifetime_ms = INITIAL_CODE_LIFETIME_MS;
        record.age_ms = 86_399_999;
        assert_eq!(check(&record), Ok(1));
        record.age_ms = 86_400_000;
        assert_eq!(check(&record), Err(EnrollmentRejection::Expired));
    }

    #[test]
    fn binds_account_and_purpose() {
        let mut other = record(EnrollmentPurpose::Activation);
        other.account_id = Uuid::from_u128(3);
        assert_eq!(check(&other), Err(EnrollmentRejection::WrongCode));

        let mut changed = record(EnrollmentPurpose::Activation);
        changed.purpose = EnrollmentPurpose::Recovery;
        assert_eq!(check(&changed), Err(EnrollmentRejection::WrongCode));

        let recovery = record(EnrollmentPurpose::Recovery);
        assert_eq!(check(&recovery), Err(EnrollmentRejection::PurposeMismatch));
    }

    #[test]
    fn denial_order() {
        let mut record = record(EnrollmentPurpose::Activation);
        record.consumed = true;
        assert_eq!(check(&record), Err(EnrollmentRejection::Consumed));
        let active = record.check(
            &code(),
            AccountStatus::Active,
            EnrollmentPurpose::Activation,
        );
        assert_eq!(active, Err(EnrollmentRejection::Consumed));
        record.consumed = false;
        let active = record.check(
            &code(),
            AccountStatus::Active,
            EnrollmentPurpose::Activation,
        );
        assert_eq!(active, Err(EnrollmentRejection::NotPending));
        record.denied_attempts = MAX_DENIED_ATTEMPTS;
        assert_eq!(check(&record), Err(EnrollmentRejection::AttemptsExhausted));
    }

    #[test]
    fn ceremony_check_replaces_the_hash_with_the_code_id() {
        use EnrollmentRejection as R;
        let mut record = record(EnrollmentPurpose::Activation);
        let run = |record: &EnrollmentCodeRecord, code_id| {
            record.check_ceremony(
                Uuid::from_u128(code_id),
                AccountStatus::Pending,
                EnrollmentPurpose::Activation,
            )
        };
        assert_eq!(run(&record, 2), Ok(i64::from(CODE_LIFETIME_MS)));
        record.consumed = true;
        assert_eq!(run(&record, 2), Err(R::Consumed));
        assert_eq!(run(&record, 9), Err(R::Superseded));
        record.consumed = false;
        record.age_ms = i64::from(CODE_LIFETIME_MS);
        assert_eq!(run(&record, 2), Err(R::Expired));
        record.denied_attempts = MAX_DENIED_ATTEMPTS;
        assert_eq!(run(&record, 9), Err(R::AttemptsExhausted));
    }
}
