use multiplayer_sdk::Result;
use uuid::Uuid;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const INDIVIDUAL: u64 = 0x0110_0001_0000_0000;
const ANONYMOUS: u64 = 0x0140_0000_0000_0000;
const INSTANCE_AND_ACCOUNT: u64 = (1 << 52) - 1;

pub(crate) fn is_user(id: u64) -> bool {
    id >> 32 == INDIVIDUAL >> 32 && id as u32 != 0
}

pub(crate) fn is_anonymous(id: u64) -> bool {
    id >> 52 == ANONYMOUS >> 52 && id != ANONYMOUS
}

pub(crate) struct Invite {
    pub host: u64,
    pub code: String,
    pub lan: bool,
}

impl Invite {
    // Two low bits select the network mode and identity type. Individual accounts have
    // a fixed instance, leaving 16 bits for a per-room value. Steam assigns a new
    // anonymous ID on each login, including up to 20 significant instance bits.
    pub fn new(host: u64, lan: bool) -> Self {
        let anonymous = is_anonymous(host);
        let payload = if anonymous {
            host & INSTANCE_AND_ACCOUNT
        } else {
            let room = Uuid::new_v4().as_u128() as u16;
            (u64::from(room) << 32) | u64::from(host as u32)
        };
        let mut bits = (payload << 2) | (u64::from(anonymous) << 1) | u64::from(lan);
        let mut bytes = [0; 11];
        let first = usize::from(bits < 1 << 50);
        for digit in bytes[first..].iter_mut().rev() {
            *digit = ALPHABET[(bits & 31) as usize];
            bits >>= 5;
        }
        let code = String::from_utf8(bytes[first..].to_vec()).unwrap();
        Self { host, code, lan }
    }

    pub fn parse(code: &str, expected_lan: Option<bool>) -> Result<Self> {
        let code = code.trim();
        if !matches!(code.len(), 10 | 11) {
            return Err("invite");
        }
        let code = code.to_ascii_uppercase();
        let mut bits = 0_u64;
        for byte in code.bytes() {
            let digit = ALPHABET.iter().position(|&c| c == byte).ok_or("invite")?;
            bits = (bits << 5) | digit as u64;
        }
        let lan = bits & 1 != 0;
        let payload = bits >> 2;
        let host = if bits & 2 == 0 {
            if code.len() != 10 || payload as u32 == 0 {
                return Err("invite");
            }
            INDIVIDUAL | u64::from(payload as u32)
        } else {
            if !(1..=INSTANCE_AND_ACCOUNT).contains(&payload)
                || (code.len() == 11 && payload < 1 << 48)
            {
                return Err("invite");
            }
            ANONYMOUS | payload
        };
        if expected_lan.is_some_and(|expected| expected != lan) {
            return Err("modeMismatch");
        }
        Ok(Self { host, code, lan })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_codes_preserve_the_identity_and_network_mode() {
        for (host, len) in [
            (76_561_198_000_000_000, 10),
            (90_297_053_128_687_658, 10),
            (ANONYMOUS | (1 << 48), 11),
            (ANONYMOUS | INSTANCE_AND_ACCOUNT, 11),
        ] {
            for lan in [false, true] {
                let code = Invite::new(host, lan).code;
                assert_eq!(code.len(), len);
                let decoded = Invite::parse(&code.to_lowercase(), Some(lan)).unwrap();
                assert_eq!(decoded.host, host);
                assert_eq!(decoded.code, code);
                assert_eq!(decoded.lan, lan);
                assert_eq!(Invite::parse(&code, Some(!lan)).err(), Some("modeMismatch"));
                assert!(Invite::parse(&format!("0{code}"), Some(lan)).is_err());
            }
        }
        for invalid in ["0000000000", "0000000002", "ZZZZZZZZZZY", "12345678++"] {
            assert_eq!(Invite::parse(invalid, None).err(), Some("invite"));
        }
    }
}
