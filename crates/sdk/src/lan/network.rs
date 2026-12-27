use crate::Result;

pub const MAX_MTU: u16 = 1500;

pub fn parse_mtu(value: &str) -> Result<u16> {
    value
        .parse()
        .ok()
        .filter(|n| (576..=MAX_MTU).contains(n))
        .ok_or("config")
}
