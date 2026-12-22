//! Builds the connection data from the vault: target and jump hosts.

use portius_core::model::{Id, VaultData};
use portius_ssh::{Auth, Endpoint, KeyAuth};

/// Why a host cannot connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    /// The target is missing something the user can fill in in the editor.
    Incomplete { host: Id, message: String },
    /// Anything else (missing jump host, loop, ...).
    Other(String),
}

impl RouteError {
    pub fn message(&self) -> &str {
        match self {
            RouteError::Incomplete { message, .. } | RouteError::Other(message) => message,
        }
    }
}

/// One hop: address, user and credentials, with inheritance resolved.
pub fn endpoint(data: &VaultData, host_id: &Id) -> Result<Endpoint, RouteError> {
    let host = data
        .host(host_id)
        .ok_or_else(|| RouteError::Other("The host is no longer in the vault.".into()))?;
    let r = data
        .resolve(host_id)
        .ok_or_else(|| RouteError::Other("The host is no longer in the vault.".into()))?;
    let incomplete = |what: &str| RouteError::Incomplete {
        host: host_id.clone(),
        message: format!("\"{}\": {what}", host.label),
    };
    let username = r
        .username
        .clone()
        .filter(|u| !u.is_empty())
        .ok_or_else(|| incomplete("no username set."))?;
    let key = match &r.key {
        Some(kid) => match data.key(kid) {
            Some(k) => Some(KeyAuth {
                private_openssh: k.private_openssh.clone(),
                passphrase: k.passphrase.clone(),
                certificate: k.certificate.clone().filter(|c| !c.trim().is_empty()),
            }),
            None => {
                return Err(incomplete("the selected key is no longer in the Keychain."));
            }
        },
        None => None,
    };
    let auth = Auth {
        key,
        password: r.password.clone().filter(|p| !p.is_empty()),
    };
    if auth.is_empty() {
        return Err(incomplete("no password or key set."));
    }
    Ok(Endpoint {
        host: r.address,
        port: r.port,
        username,
        auth,
    })
}

/// Proxy (of the first hop), environment variables (of the target) and keep-alive.
pub fn options(data: &VaultData, host_id: &Id) -> portius_ssh::SessionOptions {
    let first = data
        .jump_chain(host_id)
        .ok()
        .and_then(|c| c.first().cloned())
        .unwrap_or_else(|| host_id.clone());
    let env = data
        .resolve(host_id)
        .map(|r| {
            r.env
                .into_iter()
                .filter(|e| !e.name.trim().is_empty())
                .map(|e| (e.name, e.value))
                .collect()
        })
        .unwrap_or_default();
    portius_ssh::SessionOptions {
        proxy: data.resolve(&first).and_then(|r| r.proxy),
        env,
        keepalive_secs: data.settings.keepalive_secs,
        ..Default::default()
    }
}

/// Target and jump hosts (first one first).
pub fn route(data: &VaultData, host_id: &Id) -> Result<(Endpoint, Vec<Endpoint>), RouteError> {
    let target = endpoint(data, host_id)?;
    let chain = data
        .jump_chain(host_id)
        .map_err(|e| RouteError::Other(e.to_string()))?;
    let mut jumps = Vec::with_capacity(chain.len());
    for j in &chain {
        jumps.push(
            endpoint(data, j)
                .map_err(|e| RouteError::Other(format!("Jump host {}", e.message())))?,
        );
    }
    Ok((target, jumps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use portius_core::model::{Host, Identity, OsHint, SshKey};
    use portius_core::secret::Secret;

    fn host(label: &str, user: Option<&str>, pw: Option<&str>) -> Host {
        let mut h = Host {
            id: Id::new(),
            label: label.into(),
            address: format!("{label}.example"),
            group: None,
            tags: vec![],
            os: OsHint::Linux,
            settings: Default::default(),
            notes: String::new(),
            protocol: Default::default(),
            serial: None,
        };
        h.settings.username = user.map(Into::into);
        h.settings.password = pw.map(Secret::new);
        h
    }

    #[test]
    fn password_host_resolves() {
        let mut d = VaultData::default();
        let h = host("web", Some("root"), Some("pw"));
        let id = h.id.clone();
        d.hosts.push(h);
        let (t, jumps) = route(&d, &id).unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.username.as_str()),
            ("web.example", 22, "root")
        );
        assert_eq!(t.auth.password.unwrap().expose(), "pw");
        assert!(jumps.is_empty());
    }

    #[test]
    fn missing_user_or_credentials_is_incomplete() {
        let mut d = VaultData::default();
        let a = host("a", None, Some("pw"));
        let b = host("b", Some("u"), None);
        let (aid, bid) = (a.id.clone(), b.id.clone());
        d.hosts = vec![a, b];
        assert!(matches!(route(&d, &aid), Err(RouteError::Incomplete { host, .. }) if host == aid));
        let e = route(&d, &bid).unwrap_err();
        assert!(e.message().contains("no password or key"));
    }

    #[test]
    fn key_and_identity_are_used() {
        let mut d = VaultData::default();
        let key = SshKey {
            id: Id::new(),
            label: "k".into(),
            private_openssh: Secret::new("PRIVATE"),
            public_openssh: "ssh-ed25519 AAAA".into(),
            passphrase: Some(Secret::new("pp")),
            certificate: None,
        };
        let ident = Identity {
            id: Id::new(),
            label: "deploy".into(),
            username: "deploy".into(),
            password: None,
            key: Some(key.id.clone()),
        };
        let mut h = host("h", None, None);
        h.settings.identity = Some(ident.id.clone());
        let id = h.id.clone();
        d.keys.push(key);
        d.identities.push(ident);
        d.hosts.push(h);
        let t = endpoint(&d, &id).unwrap();
        assert_eq!(t.username, "deploy");
        let k = t.auth.key.unwrap();
        assert_eq!(k.private_openssh.expose(), "PRIVATE");
        assert_eq!(k.passphrase.unwrap().expose(), "pp");
    }

    #[test]
    fn deleted_key_is_reported() {
        let mut d = VaultData::default();
        let mut h = host("h", Some("u"), Some("pw"));
        h.settings.key = Some(Id::new());
        let id = h.id.clone();
        d.hosts.push(h);
        assert!(
            endpoint(&d, &id)
                .unwrap_err()
                .message()
                .contains("Keychain")
        );
    }

    #[test]
    fn jump_chain_is_resolved_in_order() {
        let mut d = VaultData::default();
        let a = host("a", Some("u"), Some("pw"));
        let mut b = host("b", Some("u"), Some("pw"));
        b.settings.jump_host = Some(a.id.clone());
        let mut t = host("t", Some("u"), Some("pw"));
        t.settings.jump_host = Some(b.id.clone());
        let tid = t.id.clone();
        d.hosts = vec![a, b, t];
        let (target, jumps) = route(&d, &tid).unwrap();
        assert_eq!(target.host, "t.example");
        let hops: Vec<_> = jumps.iter().map(|j| j.host.as_str()).collect();
        assert_eq!(hops, ["a.example", "b.example"]);
    }

    #[test]
    fn broken_jump_host_is_reported_as_jump_problem() {
        let mut d = VaultData::default();
        let a = host("a", None, Some("pw"));
        let mut t = host("t", Some("u"), Some("pw"));
        t.settings.jump_host = Some(a.id.clone());
        let tid = t.id.clone();
        d.hosts = vec![a, t];
        let e = route(&d, &tid).unwrap_err();
        assert!(matches!(e, RouteError::Other(_)));
        assert!(e.message().starts_with("Jump host"));
    }
}
