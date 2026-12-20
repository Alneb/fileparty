//! The IdP's current user list (`idp-users`), for tokens.
//!
//! A token request carries no IdP headers, so without this a token's owner and groups are
//! whatever they were at creation: removing someone from the IdP did not revoke their tokens
//! (security review 2026-12-09, finding 5). With `idp-users` set, a token works only while its
//! owner is in this list and not disabled, and the owner's IdP groups are read from it at use.
//!
//! The file: a JSON map `{ "<user>": { "groups": [...], "disabled": bool, ... } }` (other
//! fields ignored, `null` = unset), e.g. Authelia's users without password hashes. Re-read
//! when its mtime changes. Unreadable or malformed → every token is refused (fail closed).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct IdpUser {
    #[serde(default, deserialize_with = "null_default")]
    pub groups: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub disabled: bool,
}

fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

type Users = HashMap<String, IdpUser>;

pub struct IdpUsers {
    path: PathBuf,
    cache: Mutex<Option<(SystemTime, Users)>>,
}

/// Why a token's owner could not be confirmed.
#[derive(Debug, PartialEq, Eq)]
pub enum Unconfirmed {
    /// Not in the list, or disabled.
    Gone,
    /// The list could not be read: nobody is confirmed.
    Unreadable,
}

impl IdpUsers {
    pub fn new(path: PathBuf) -> Self {
        IdpUsers {
            path,
            cache: Mutex::new(None),
        }
    }

    /// The owner's current IdP entry, if they still exist and are enabled.
    pub fn current(&self, user: &str) -> Result<IdpUser, Unconfirmed> {
        let mtime = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .map_err(|_| Unconfirmed::Unreadable)?;
        let mut c = self.cache.lock().expect("idp users lock");
        if c.as_ref().is_none_or(|(t, _)| *t != mtime) {
            let text = std::fs::read_to_string(&self.path).map_err(|_| Unconfirmed::Unreadable)?;
            let users: Users = serde_json::from_str(&text).map_err(|_| {
                *c = None;
                Unconfirmed::Unreadable
            })?;
            *c = Some((mtime, users));
        }
        let (_, users) = c.as_ref().expect("filled above");
        users
            .get(user)
            .filter(|u| !u.disabled)
            .cloned()
            .ok_or(Unconfirmed::Gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_gone_disabled_unreadable() {
        let dir = std::env::temp_dir().join(format!("fp-idp-users-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("users.json");
        std::fs::write(&f, r#"{"alice":{"groups":["user"],"displayName":null},"bob":{"groups":null,"disabled":true}}"#).unwrap();
        let u = IdpUsers::new(f.clone());
        assert_eq!(u.current("alice").unwrap().groups, vec!["user"]);
        assert_eq!(u.current("bob").unwrap_err(), Unconfirmed::Gone);
        assert_eq!(u.current("carol").unwrap_err(), Unconfirmed::Gone);
        std::fs::write(&f, "not json").unwrap();
        // a new mtime may equal the old one within the filesystem's resolution: force it
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(u.current("alice").unwrap_err(), Unconfirmed::Unreadable);
        std::fs::remove_file(&f).unwrap();
        assert_eq!(u.current("alice").unwrap_err(), Unconfirmed::Unreadable);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
