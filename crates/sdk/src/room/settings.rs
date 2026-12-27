use super::MAX_PEERS;
use crate::Result;
use ring::hmac;
use std::{collections::HashMap, time::Duration};

pub fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub fn valid_limit(limit: u16) -> bool {
    (2..=MAX_PEERS as u16 + 1).contains(&limit)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Visibility {
    Private,
    FriendsOnly,
    Public,
}

#[derive(Clone)]
pub struct RoomSettings {
    pub name: String,
    pub limit: u16,
    pub visibility: Visibility,
    pub allow_anonymous: bool,
    name_field: Option<String>,
    password_field: Option<String>,
    pub(super) password: Option<hmac::Key>,
    pub(super) attempts: usize,
    pub(super) window: Duration,
}

impl RoomSettings {
    pub fn locked(&self) -> bool {
        self.password.is_some()
    }

    pub(super) fn private(
        host: &str,
        name_field: Option<&str>,
        password_field: Option<&str>,
    ) -> Self {
        Self {
            name: host.into(),
            limit: 8,
            visibility: Visibility::Private,
            allow_anonymous: true,
            name_field: name_field.map(str::to_owned),
            password_field: password_field.map(str::to_owned),
            password: None,
            attempts: 5,
            window: Duration::from_secs(60),
        }
    }

    pub(super) fn updated(
        &self,
        config: &HashMap<String, String>,
        host: &str,
        anonymous: bool,
    ) -> Result<Self> {
        let mut next = self.clone();
        if let Some(value) = self.name_field.as_ref().and_then(|key| config.get(key)) {
            let name = value.trim();
            next.name = if name.is_empty() {
                host.into()
            } else {
                name.into()
            };
        }
        if let Some(value) = config.get("capacity") {
            next.limit = value.parse().map_err(|_| "room")?;
        }
        if !valid_name(&next.name) || !valid_limit(next.limit) {
            return Err("room");
        }
        if let Some(value) = config.get("visibility") {
            next.visibility = match value.as_str() {
                "private" => Visibility::Private,
                "friends" if !anonymous => Visibility::FriendsOnly,
                "public" if !anonymous => Visibility::Public,
                _ => return Err("config"),
            };
        }
        if let Some(value) = config.get("allowAnonymous") {
            next.allow_anonymous = value.parse().map_err(|_| "config")?;
        }
        let Some(password_field) = &self.password_field else {
            return Ok(next);
        };
        if let Some(value) = config.get(password_field) {
            next.password =
                (!value.is_empty()).then(|| hmac::Key::new(hmac::HMAC_SHA256, value.as_bytes()));
        }
        if let Some(value) = config.get("passwordAttempts") {
            next.attempts = value.parse().map_err(|_| "config")?;
        }
        if let Some(value) = config.get("passwordWindow") {
            next.window = Duration::from_secs(value.parse().map_err(|_| "config")?);
        }
        if !(1..=10).contains(&next.attempts) || !(10..=600).contains(&next.window.as_secs()) {
            return Err("config");
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_settings_apply_only_requested_fields_and_restrict_anonymous_hosts() {
        let initial = RoomSettings::private("Host", Some("title"), Some("key"));
        let patch = HashMap::from([
            ("title".into(), "Updated".into()),
            ("key".into(), "secret".into()),
            ("capacity".into(), "3".into()),
            ("allowAnonymous".into(), "false".into()),
        ]);
        let updated = initial.updated(&patch, "Host", true).unwrap();
        assert_eq!(updated.name, "Updated");
        assert_eq!(updated.limit, 3);
        assert!(!updated.allow_anonymous);
        let public = HashMap::from([("visibility".into(), "public".into())]);
        assert!(updated.updated(&public, "Host", true).is_err());
        let listed = updated.updated(&public, "Host", false).unwrap();
        assert_eq!(listed.visibility, Visibility::Public);
        assert!(listed.password.is_some());
        let clear = HashMap::from([("key".into(), String::new())]);
        assert!(
            listed
                .updated(&clear, "Host", false)
                .unwrap()
                .password
                .is_none()
        );
        for (key, value) in [
            ("capacity", "18"),
            ("passwordWindow", "9"),
            ("passwordAttempts", "0"),
        ] {
            let invalid = HashMap::from([(key.into(), value.into())]);
            assert!(listed.updated(&invalid, "Host", false).is_err());
        }
    }
}
