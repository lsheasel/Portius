//! Import `~/.ssh/config` with OpenSSH's rules (`man ssh_config`): for every concrete
//! alias, each option takes the first value from all matching `Host` blocks.
//! Commands from the file (`ProxyCommand` and relatives) are never imported.

use super::{ApplyReport, MAX_HOSTS, Warnings, limit_text, parse_port, shown};
use crate::model::{ConnectionSettings, DEFAULT_SSH_PORT, Host, Id, OsHint, VaultData};
use crate::validate;
use std::collections::{HashMap, HashSet};

const TAG: &str = "ssh-config";
/// OpenSSH allows at most this many IdentityFile entries.
const MAX_IDENTITY_FILES: usize = 100;

/// Options that run commands. Never import, always report.
const FORBIDDEN: [(&str, &str); 4] = [
    ("proxycommand", "ProxyCommand"),
    ("localcommand", "LocalCommand"),
    ("permitlocalcommand", "PermitLocalCommand"),
    ("knownhostscommand", "KnownHostsCommand"),
];

/// Options with exactly one value.
const SINGLE: [&str; 5] = ["hostname", "user", "port", "identityfile", "proxyjump"];

/// A host from the ssh_config, values already checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigHost {
    pub alias: String,
    /// Address (HostName or alias), checked via `validate::hostname`.
    pub hostname: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// Paths as in the file (`~` not expanded). Not read or stored here;
    /// the UI does that.
    pub identity_files: Vec<String>,
    /// Value of ProxyJump as in the file. Checked in [`apply_ssh_config`].
    pub proxy_jump: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigImport {
    pub hosts: Vec<ConfigHost>,
    pub warnings: Vec<String>,
}

/// An option: keyword in lower case and values.
struct Opt {
    key: String,
    args: Vec<String>,
}

/// A `Host` block. `patterns == None` is the part before the first `Host`,
/// which applies to all hosts.
struct Block {
    patterns: Option<Vec<String>>,
    /// Patterns in lower case as chars, `true` means negated.
    matchers: Vec<(bool, Vec<char>)>,
    opts: Vec<Opt>,
}

impl Block {
    fn new(patterns: Option<Vec<String>>) -> Self {
        let matchers = patterns
            .iter()
            .flatten()
            .map(|p| {
                let lower = p.to_ascii_lowercase();
                match lower.strip_prefix('!') {
                    Some(neg) => (true, neg.chars().collect()),
                    None => (false, lower.chars().collect()),
                }
            })
            .collect();
        Self {
            patterns,
            matchers,
            opts: Vec::new(),
        }
    }
}

pub fn parse_ssh_config(text: &str) -> ConfigImport {
    let mut w = Warnings::default();
    let text = limit_text(text, &mut w);
    let blocks = parse_blocks(text, &mut w);

    let mut seen = HashSet::new();
    let mut aliases = Vec::new();
    for pats in blocks.iter().filter_map(|b| b.patterns.as_ref()) {
        for p in pats {
            if is_concrete(p) && seen.insert(p.to_ascii_lowercase()) {
                aliases.push(p.as_str());
            }
        }
    }
    if aliases.len() > MAX_HOSTS {
        w.push(format!(
            "More than {MAX_HOSTS} hosts, only the first {MAX_HOSTS} are imported."
        ));
        aliases.truncate(MAX_HOSTS);
    }

    let hosts = aliases
        .into_iter()
        .filter_map(|a| resolve_alias(a, &blocks, &mut w))
        .collect();
    ConfigImport {
        hosts,
        warnings: w.finish(),
    }
}

/// Splits the file into blocks. Match blocks and Include are reported and
/// skipped.
fn parse_blocks(text: &str, w: &mut Warnings) -> Vec<Block> {
    let mut blocks = vec![Block::new(None)];
    let mut skipping = false;
    let mut match_warned = false;
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let (key, args) = match split_line(raw) {
            Ok(Some(x)) => x,
            Ok(None) => continue,
            Err(e) => {
                w.push(format!("Line {n}: {e}, line skipped."));
                continue;
            }
        };
        match key.as_str() {
            "host" => {
                skipping = args.is_empty();
                if skipping {
                    w.push(format!("Line {n}: Host without a name, block skipped."));
                } else {
                    blocks.push(Block::new(Some(args)));
                }
            }
            "match" => {
                skipping = true;
                if !match_warned {
                    w.push("Match blocks are not imported.");
                    match_warned = true;
                }
            }
            _ if skipping => {}
            "include" => w.push(format!(
                "Line {n}: Include is not followed ({}).",
                shown(&args.join(" "))
            )),
            k if SINGLE.contains(&k) && args.len() != 1 => {
                w.push(format!(
                    "Line {n}: {} needs exactly one value, line skipped.",
                    shown(raw.trim())
                ));
            }
            _ => {
                if let Some(b) = blocks.last_mut() {
                    b.opts.push(Opt { key, args });
                }
            }
        }
    }
    blocks
}

/// Splits a line into keyword (lower case) and values. `Ok(None)` for an
/// empty line or a comment.
fn split_line(line: &str) -> Result<Option<(String, Vec<String>)>, &'static str> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let key = line[..end].to_ascii_lowercase();
    let mut rest = line[end..].trim_start();
    if let Some(r) = rest.strip_prefix('=') {
        rest = r.trim_start();
    }
    Ok(Some((key, tokenize(rest)?)))
}

/// Splits values like OpenSSH: whitespace separates, `"` and `'` group,
/// `\` escapes quotes, backslash and space, `#` at the start of a value
/// begins a comment.
fn tokenize(s: &str) -> Result<Vec<String>, &'static str> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        match chars.peek() {
            None | Some('#') => break,
            Some(_) => {}
        }
        let mut tok = String::new();
        let mut quote: Option<char> = None;
        while let Some(&c) = chars.peek() {
            if quote.is_none() && c.is_whitespace() {
                break;
            }
            chars.next();
            match (quote, c) {
                (_, '\\') => match chars.peek() {
                    Some(&n) if matches!(n, '"' | '\'' | '\\') || (quote.is_none() && n == ' ') => {
                        tok.push(n);
                        chars.next();
                    }
                    _ => tok.push('\\'),
                },
                (Some(q), c) if c == q => quote = None,
                (None, '"' | '\'') => quote = Some(c),
                _ => tok.push(c),
            }
        }
        if quote.is_some() {
            return Err("Unclosed quote");
        }
        out.push(tok);
    }
    Ok(out)
}

/// Alias without wildcards and without negation.
fn is_concrete(p: &str) -> bool {
    !p.is_empty() && !p.contains(['*', '?']) && !p.starts_with('!')
}

/// A block matches if one pattern matches and no negated pattern matches.
/// `alias` is lower case.
fn block_matches(b: &Block, alias: &[char]) -> bool {
    if b.patterns.is_none() {
        return true;
    }
    let mut hit = false;
    for (neg, p) in &b.matchers {
        if glob(p, alias) {
            if *neg {
                return false;
            }
            hit = true;
        }
    }
    hit
}

/// Glob with `*` (any number of characters) and `?` (exactly one character).
/// No recursion, so malicious patterns cannot blow up.
fn glob(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Values for an alias from all matching blocks, the first value wins.
fn resolve_alias(alias: &str, blocks: &[Block], w: &mut Warnings) -> Option<ConfigHost> {
    let name = shown(alias);
    let mut hostname: Option<&str> = None;
    let mut port: Option<&str> = None;
    let mut user: Option<&str> = None;
    let mut proxy_jump: Option<&str> = None;
    // Like OpenSSH: ProxyCommand and ProxyJump exclude each other, the first one applies.
    let mut proxy_decided = false;
    let mut identity_files: Vec<String> = Vec::new();
    let mut forbidden_warned: Vec<&str> = Vec::new();

    let lower: Vec<char> = alias.to_ascii_lowercase().chars().collect();
    for b in blocks.iter().filter(|b| block_matches(b, &lower)) {
        for o in &b.opts {
            let first = o.args.first().map(String::as_str);
            match o.key.as_str() {
                "hostname" => hostname = hostname.or(first),
                "port" => port = port.or(first),
                "user" => user = user.or(first),
                "identityfile" => {
                    if let Some(f) = first
                        && !identity_files.iter().any(|x| x == f)
                    {
                        identity_files.push(f.to_string());
                    }
                }
                "proxyjump" => {
                    if !proxy_decided {
                        proxy_decided = true;
                        proxy_jump = first;
                    }
                }
                key => {
                    let Some(&(k, shown_key)) = FORBIDDEN.iter().find(|(k, _)| *k == key) else {
                        continue;
                    };
                    let disabled = o.args.len() == 1 && o.args[0].eq_ignore_ascii_case("none");
                    if k == "proxycommand" {
                        proxy_decided = true;
                    }
                    if !disabled && !forbidden_warned.contains(&k) {
                        forbidden_warned.push(k);
                        w.push(format!(
                            "{name}: {shown_key} is not imported for security reasons."
                        ));
                    }
                }
            }
        }
    }

    let address_src = match hostname.map(|h| expand_hostname(h, alias)) {
        None => alias.to_string(),
        Some(Ok(h)) => h,
        Some(Err(token)) => {
            w.push(format!(
                "{name}: HostName with {} is not imported, the alias is used as the address.",
                shown(&token)
            ));
            alias.to_string()
        }
    };
    let hostname = match validate::hostname(&address_src) {
        Ok(h) => h,
        Err(e) => {
            w.push(format!(
                "{name}: Address \"{}\" invalid ({e}), host skipped.",
                shown(&address_src)
            ));
            return None;
        }
    };

    let port = port.and_then(|p| {
        let parsed = parse_port(p);
        if parsed.is_none() {
            w.push(format!(
                "{name}: Port \"{}\" invalid, field left out.",
                shown(p)
            ));
        }
        parsed
    });

    let user = user.and_then(|u| {
        if u.contains('%') {
            w.push(format!("{name}: User with a % token is not imported."));
            return None;
        }
        match validate::username(u) {
            Ok(u) => Some(u),
            Err(e) => {
                w.push(format!(
                    "{name}: User \"{}\" invalid ({e}), field left out.",
                    shown(u)
                ));
                None
            }
        }
    });

    if identity_files.len() > MAX_IDENTITY_FILES {
        w.push(format!(
            "{name}: More than {MAX_IDENTITY_FILES} IdentityFile, rest left out."
        ));
        identity_files.truncate(MAX_IDENTITY_FILES);
    }

    Some(ConfigHost {
        alias: alias.to_string(),
        hostname,
        port,
        user,
        identity_files,
        proxy_jump: proxy_jump.map(|p| p.trim().to_string()),
    })
}

/// `%h` becomes the alias, `%%` becomes `%`. Any other token is an error
/// (the token is returned for the message).
fn expand_hostname(value: &str, alias: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut it = value.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('h') => out.push_str(alias),
            Some('%') => out.push('%'),
            Some(o) => return Err(format!("%{o}")),
            None => return Err("%".into()),
        }
    }
    Ok(out)
}

/// Known host with effective values (after groups), for duplicates and jumps.
struct Known {
    id: Id,
    address: String,
    port: u16,
    user: Option<String>,
}

/// What is shared while creating hosts.
struct Ctx<'a> {
    group: Option<Id>,
    index: Vec<Known>,
    report: ApplyReport,
    w: Warnings,
    /// Lower-case alias to host id and values from the file.
    aliases: HashMap<String, (Id, &'a ConfigHost)>,
}

/// Creates hosts (in `group`, if set) and maps ProxyJump to a host.
/// Duplicates (same address, port, user) are skipped.
pub fn apply_ssh_config(
    data: &mut VaultData,
    import: &ConfigImport,
    group: Option<&Id>,
) -> ApplyReport {
    let mut w = Warnings::default();
    let group = match group {
        Some(g) if data.group(g).is_none() => {
            w.push("The chosen group does not exist, hosts are created without a group.");
            None
        }
        g => g.cloned(),
    };
    let index = data
        .hosts
        .iter()
        .filter_map(|h| {
            let r = data.resolve(&h.id)?;
            Some(Known {
                id: h.id.clone(),
                address: r.address.to_ascii_lowercase(),
                port: r.port,
                user: r.username,
            })
        })
        .collect();
    let mut ctx = Ctx {
        group,
        index,
        report: ApplyReport::default(),
        w,
        aliases: HashMap::new(),
    };

    let mut added: Vec<(Id, &ConfigHost)> = Vec::new();
    for (i, ch) in import.hosts.iter().enumerate() {
        if i >= MAX_HOSTS {
            ctx.w.push(format!(
                "More than {MAX_HOSTS} hosts, only the first {MAX_HOSTS} are imported."
            ));
            break;
        }
        let Some((id, is_new)) = add_config_host(data, &mut ctx, ch) else {
            continue;
        };
        ctx.aliases
            .entry(ch.alias.to_ascii_lowercase())
            .or_insert((id.clone(), ch));
        if is_new {
            added.push((id, ch));
        }
    }
    for (id, ch) in added {
        if let Some(spec) = &ch.proxy_jump {
            link_jump(data, &mut ctx, &id, &ch.alias, spec);
        }
    }
    let mut report = ctx.report;
    report.warnings = ctx.w.finish();
    report
}

/// Checks and creates a host. Returns the id and whether it is new
/// (otherwise the id of the same existing host).
fn add_config_host(data: &mut VaultData, ctx: &mut Ctx, ch: &ConfigHost) -> Option<(Id, bool)> {
    let name = shown(&ch.alias);
    let label = match validate::label(&ch.alias) {
        Ok(l) => l,
        Err(e) => {
            ctx.w.push(format!("{name}: {e} Host skipped."));
            return None;
        }
    };
    let address = match validate::hostname(&ch.hostname) {
        Ok(a) => a,
        Err(e) => {
            ctx.w.push(format!("{name}: {e} Host skipped."));
            return None;
        }
    };
    let port = ch.port.filter(|&p| {
        let ok = validate::port(p.into()).is_ok();
        if !ok {
            ctx.w.push(format!("{name}: Port invalid, field left out."));
        }
        ok
    });
    let user = ch
        .user
        .as_deref()
        .and_then(|u| match validate::username(u) {
            Ok(u) => Some(u),
            Err(e) => {
                ctx.w.push(format!("{name}: {e} Field left out."));
                None
            }
        });
    let (eff_port, eff_user) = effective(data, ctx.group.as_ref(), port, user.clone());
    if let Some(k) = ctx
        .index
        .iter()
        .find(|k| k.address == address && k.port == eff_port && k.user == eff_user)
    {
        ctx.report.skipped_existing += 1;
        return Some((k.id.clone(), false));
    }
    let id = push_host(data, ctx, label, address, port, user);
    ctx.report.added += 1;
    Some((id, true))
}

/// Port and user as they would apply after inheriting from the group.
fn effective(
    data: &VaultData,
    group: Option<&Id>,
    port: Option<u16>,
    user: Option<String>,
) -> (u16, Option<String>) {
    let chain = data.group_chain(group);
    let port = port
        .or_else(|| chain.iter().find_map(|g| g.settings.port))
        .unwrap_or(DEFAULT_SSH_PORT);
    let user = user.or_else(|| chain.iter().find_map(|g| g.settings.username.clone()));
    (port, user)
}

fn push_host(
    data: &mut VaultData,
    ctx: &mut Ctx,
    label: String,
    address: String,
    port: Option<u16>,
    user: Option<String>,
) -> Id {
    let id = Id::new();
    let (eff_port, eff_user) = effective(data, ctx.group.as_ref(), port, user.clone());
    ctx.index.push(Known {
        id: id.clone(),
        address: address.clone(),
        port: eff_port,
        user: eff_user,
    });
    data.hosts.push(Host {
        id: id.clone(),
        label,
        address,
        group: ctx.group.clone(),
        tags: vec![TAG.to_string()],
        os: OsHint::default(),
        settings: ConnectionSettings {
            port,
            username: user,
            ..Default::default()
        },
        notes: String::new(),
        protocol: Default::default(),
        serial: None,
    });
    id
}

/// A hop `[ssh://][user@]host[:port]`, parts not checked yet except the port.
struct JumpSpec<'s> {
    user: Option<&'s str>,
    host: &'s str,
    port: Option<u16>,
}

fn parse_jump(spec: &str) -> Option<JumpSpec<'_>> {
    let s = spec.strip_prefix("ssh://").unwrap_or(spec);
    let (user, hp) = match s.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, s),
    };
    let (host, port) = if let Some(rest) = hp.strip_prefix('[') {
        let (h, after) = rest.split_once(']')?;
        let port = match after {
            "" => None,
            a => Some(parse_port(a.strip_prefix(':')?)?),
        };
        (h, port)
    } else if hp.matches(':').count() == 1 {
        let (h, p) = hp.split_once(':')?;
        (h, Some(parse_port(p)?))
    } else {
        (hp, None)
    };
    (!host.is_empty()).then_some(JumpSpec { user, host, port })
}

/// Sets the jump host of a new host: alias from the file, otherwise an
/// existing host with the same address and port, otherwise a new host.
fn link_jump(data: &mut VaultData, ctx: &mut Ctx, host_id: &Id, alias: &str, spec: &str) {
    let name = shown(alias);
    if spec.eq_ignore_ascii_case("none") {
        ctx.w
            .push(format!("{name}: ProxyJump none, no jump host imported."));
        return;
    }
    if spec.contains(',') {
        ctx.w.push(format!(
            "{name}: Multiple jump hosts are not imported, host created without a jump."
        ));
        return;
    }
    let Some(jump_id) = jump_target(data, ctx, spec) else {
        ctx.w.push(format!(
            "{name}: ProxyJump \"{}\" invalid, no jump host imported.",
            shown(spec)
        ));
        return;
    };
    if &jump_id == host_id {
        ctx.w
            .push(format!("{name}: A host cannot be its own jump host."));
        return;
    }
    let Some(h) = data.hosts.iter_mut().find(|h| &h.id == host_id) else {
        return;
    };
    h.settings.jump_host = Some(jump_id);
    if data.jump_chain(host_id).is_err() {
        if let Some(h) = data.hosts.iter_mut().find(|h| &h.id == host_id) {
            h.settings.jump_host = None;
        }
        ctx.w.push(format!(
            "{name}: Jump hosts form a loop or are too many, no jump imported."
        ));
    }
}

/// Id of the jump host, created if needed. `None` if invalid.
fn jump_target(data: &mut VaultData, ctx: &mut Ctx, spec: &str) -> Option<Id> {
    if let Some((id, _)) = ctx.aliases.get(&spec.to_ascii_lowercase()) {
        return Some(id.clone());
    }
    let js = parse_jump(spec)?;
    let user = js.user.map(validate::username).transpose().ok()?;
    // Alias with its own user or port: the alias's values as the base.
    let (address, port, user) = match ctx.aliases.get(&js.host.to_ascii_lowercase()) {
        Some((_, ch)) => (
            ch.hostname.clone(),
            js.port.or(ch.port),
            user.or_else(|| ch.user.clone()),
        ),
        None => (validate::hostname(js.host).ok()?, js.port, user),
    };
    let (eff_port, eff_user) = effective(data, ctx.group.as_ref(), port, user.clone());
    let same = |k: &&Known| k.address == address && k.port == eff_port;
    // Same user preferred, otherwise same address and port is enough.
    let found = ctx
        .index
        .iter()
        .filter(same)
        .find(|k| k.user == eff_user)
        .or_else(|| ctx.index.iter().find(same))
        .map(|k| k.id.clone());
    if found.is_some() {
        return found;
    }
    let label = validate::label(spec).ok()?;
    let id = push_host(data, ctx, label, address, port, user);
    ctx.report.added += 1;
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Group;

    fn host<'a>(imp: &'a ConfigImport, alias: &str) -> &'a ConfigHost {
        imp.hosts
            .iter()
            .find(|h| h.alias == alias)
            .unwrap_or_else(|| panic!("{alias} missing"))
    }

    fn has_warning(warnings: &[String], part: &str) -> bool {
        warnings.iter().any(|w| w.contains(part))
    }

    fn vault_host<'a>(data: &'a VaultData, label: &str) -> &'a Host {
        data.hosts
            .iter()
            .find(|h| h.label == label)
            .unwrap_or_else(|| panic!("{label} missing"))
    }

    #[test]
    fn proxy_command_is_dropped_and_reported() {
        let imp = parse_ssh_config(
            "Host web\n  HostName web.example.com\n  ProxyCommand nc -X 5 %h %p\n  User deploy\n",
        );
        let web = host(&imp, "web");
        assert_eq!(web.hostname, "web.example.com");
        assert_eq!(web.user.as_deref(), Some("deploy"));
        assert_eq!(web.proxy_jump, None);
        assert!(
            imp.warnings
                .contains(&"web: ProxyCommand is not imported for security reasons.".into()),
            "{:?}",
            imp.warnings
        );
        let debug = format!("{imp:?}");
        assert!(
            !debug.contains("nc -X"),
            "the command must not end up anywhere"
        );
    }

    #[test]
    fn other_command_options_are_reported_per_host() {
        let imp = parse_ssh_config(
            "Host *\n  LocalCommand calc\n  PermitLocalCommand yes\n  KnownHostsCommand /bin/x\nHost a b\n",
        );
        assert_eq!(imp.hosts.len(), 2);
        for alias in ["a", "b"] {
            for key in ["LocalCommand", "PermitLocalCommand", "KnownHostsCommand"] {
                assert!(
                    has_warning(&imp.warnings, &format!("{alias}: {key} is")),
                    "{alias} {key}: {:?}",
                    imp.warnings
                );
            }
        }
    }

    #[test]
    fn proxy_command_first_blocks_later_proxy_jump() {
        let imp = parse_ssh_config("Host a\n  ProxyCommand ssh x\nHost *\n  ProxyJump bastion\n");
        assert_eq!(host(&imp, "a").proxy_jump, None);
        let imp = parse_ssh_config("Host a\n  ProxyCommand none\n");
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    }

    #[test]
    fn invalid_address_is_skipped() {
        let imp = parse_ssh_config(
            "Host evil\n  HostName -oProxyCommand=calc\nHost bad\n  HostName \"a b\"\nHost ok\n",
        );
        assert_eq!(imp.hosts.len(), 1);
        assert_eq!(imp.hosts[0].alias, "ok");
        assert!(has_warning(&imp.warnings, "evil: Address"));
        assert!(has_warning(&imp.warnings, "bad: Address"));
    }

    #[test]
    fn invalid_port_and_user_are_left_out() {
        let imp = parse_ssh_config(
            "Host a\n  Port 0\n  User \"ro ot\"\nHost b\n  Port 99999\n  User -l\nHost c\n  Port ssh\n  User %u\n",
        );
        for alias in ["a", "b", "c"] {
            let h = host(&imp, alias);
            assert_eq!((h.port, h.user.as_deref()), (None, None), "{alias}");
        }
        assert!(has_warning(&imp.warnings, "a: Port \"0\" invalid"));
        assert!(has_warning(&imp.warnings, "a: User \"ro ot\" invalid"));
        assert!(has_warning(&imp.warnings, "c: User with a % token"));
    }

    #[test]
    fn control_chars_never_reach_warnings() {
        let imp = parse_ssh_config("Host \"x\x1b[2Jy\"\n  ProxyCommand calc\n");
        assert!(imp.warnings.iter().all(|w| !w.contains('\x1b')));
    }

    #[test]
    fn host_star_gives_defaults_own_value_wins_first_value_wins() {
        let imp = parse_ssh_config(
            "Host web\n  User web-user\n  Port 2200\n  Port 2300\nHost *\n  User default\n  Port 22\n  IdentityFile ~/.ssh/id_ed25519\nHost db\n  HostName db.internal\nHost web\n  User late\n",
        );
        let web = host(&imp, "web");
        assert_eq!(web.user.as_deref(), Some("web-user"));
        assert_eq!(web.port, Some(2200));
        assert_eq!(web.hostname, "web");
        assert_eq!(web.identity_files, vec!["~/.ssh/id_ed25519".to_string()]);
        let db = host(&imp, "db");
        assert_eq!(db.user.as_deref(), Some("default"));
        assert_eq!(db.port, Some(22));
        assert_eq!(db.hostname, "db.internal");
        assert_eq!(imp.hosts.len(), 2, "web only once");
    }

    #[test]
    fn host_star_first_wins_over_later_specific_block() {
        let imp = parse_ssh_config("Host *\n  User all\nHost web\n  User web\n");
        assert_eq!(host(&imp, "web").user.as_deref(), Some("all"));
    }

    #[test]
    fn options_before_first_host_apply_to_all() {
        let imp = parse_ssh_config("User global\n\nHost a\n");
        assert_eq!(host(&imp, "a").user.as_deref(), Some("global"));
    }

    #[test]
    fn negation_excludes_hosts() {
        let imp = parse_ssh_config(
            "Host * !bastion\n  ProxyJump bastion\nHost bastion web\nHost !only-negated\n  User x\n",
        );
        assert_eq!(host(&imp, "web").proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(host(&imp, "bastion").proxy_jump, None);
        assert_eq!(host(&imp, "web").user, None);
        assert_eq!(imp.hosts.len(), 2);
    }

    #[test]
    fn glob_patterns() {
        let glob = |p: &str, t: &str| {
            let (p, t): (Vec<char>, Vec<char>) = (p.chars().collect(), t.chars().collect());
            super::glob(&p, &t)
        };
        assert!(glob("*.example.com", "web.example.com"));
        assert!(glob("web??", "web01"));
        assert!(!glob("web??", "web1"));
        assert!(glob("*", ""));
        assert!(!glob("a*b", "acbd"));
        // Many stars stay fast
        assert!(!glob(&"*a".repeat(50), &"a".repeat(40)));
        let imp = parse_ssh_config("Host *.Example.COM\n  User u\nHost web.example.com\n");
        assert_eq!(host(&imp, "web.example.com").user.as_deref(), Some("u"));
    }

    #[test]
    fn key_value_with_equals_quotes_and_comments() {
        let imp = parse_ssh_config(
            "HOST=a\n  hostname = a.example.com\n  USER=\"admin\"\n  Port=2222 # comment\n  IdentityFile \"C:\\Users\\me\\.ssh\\id ed\"\n# Host hidden\n",
        );
        let a = host(&imp, "a");
        assert_eq!(a.hostname, "a.example.com");
        assert_eq!(a.user.as_deref(), Some("admin"));
        assert_eq!(a.port, Some(2222));
        assert_eq!(
            a.identity_files,
            vec![r"C:\Users\me\.ssh\id ed".to_string()]
        );
        assert_eq!(imp.hosts.len(), 1);
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    }

    #[test]
    fn broken_lines_are_reported() {
        let imp = parse_ssh_config("Host a\n  User \"open\n  Port 22 23\nHost\n");
        assert!(has_warning(&imp.warnings, "Line 2: Unclosed quote"));
        assert!(has_warning(&imp.warnings, "Line 3:"));
        assert!(has_warning(&imp.warnings, "Line 4: Host without a name"));
        assert_eq!(host(&imp, "a").port, None);
    }

    #[test]
    fn match_and_include_are_reported() {
        let imp = parse_ssh_config(
            "Include ~/.ssh/config.d/*\nHost a\n  User a\nMatch host b exec \"calc\"\n  User from-match\nMatch all\n  Port 1\nHost b\n",
        );
        assert!(has_warning(&imp.warnings, "Match blocks are not imported"));
        assert_eq!(
            imp.warnings
                .iter()
                .filter(|w| w.contains("Match blocks"))
                .count(),
            1
        );
        assert!(has_warning(
            &imp.warnings,
            "Line 1: Include is not followed"
        ));
        let b = host(&imp, "b");
        assert_eq!((b.user.as_deref(), b.port), (None, None));
    }

    #[test]
    fn hostname_tokens() {
        let imp = parse_ssh_config(
            "Host web\n  HostName %h.example.com\nHost odd\n  HostName %r.example.com\n",
        );
        assert_eq!(host(&imp, "web").hostname, "web.example.com");
        assert_eq!(host(&imp, "odd").hostname, "odd");
        assert!(has_warning(&imp.warnings, "odd: HostName with %r"));
    }

    #[test]
    fn too_many_hosts_are_cut() {
        let mut text = String::new();
        for i in 0..(MAX_HOSTS + 10) {
            text.push_str(&format!("Host h{i}\n"));
        }
        let imp = parse_ssh_config(&text);
        assert_eq!(imp.hosts.len(), MAX_HOSTS);
        assert!(has_warning(&imp.warnings, "More than 2000 hosts"));
    }

    #[test]
    fn huge_text_is_cut() {
        let mut text = String::from("Host first\n");
        text.push_str(&"# padding\n".repeat(super::super::MAX_TEXT / 10));
        text.push_str("Host last\n");
        let imp = parse_ssh_config(&text);
        assert_eq!(imp.hosts.len(), 1);
        assert!(has_warning(&imp.warnings, "larger than 1 MiB"));
    }

    #[test]
    fn apply_creates_hosts_with_label_tag_group() {
        let mut data = VaultData::default();
        let g = Group {
            id: Id::new(),
            name: "Import".into(),
            parent: None,
            settings: ConnectionSettings::default(),
        };
        let gid = g.id.clone();
        data.groups.push(g);
        let imp = parse_ssh_config(
            "Host web\n  HostName Web.Example.com\n  User deploy\n  Port 2222\n  IdentityFile ~/.ssh/id\n",
        );
        let r = apply_ssh_config(&mut data, &imp, Some(&gid));
        assert_eq!((r.added, r.skipped_existing), (1, 0));
        let h = vault_host(&data, "web");
        assert_eq!(h.address, "web.example.com");
        assert_eq!(h.group, Some(gid));
        assert_eq!(h.tags, vec!["ssh-config".to_string()]);
        assert_eq!(h.settings.port, Some(2222));
        assert_eq!(h.settings.username.as_deref(), Some("deploy"));
        assert_eq!(h.settings.key, None, "IdentityFile is not stored");
    }

    #[test]
    fn apply_skips_duplicates() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config(
            "Host a\n  HostName srv\n  User root\nHost b\n  HostName SRV\n  User root\n  Port 22\nHost c\n  HostName srv\n  User other\n",
        );
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!((r.added, r.skipped_existing), (2, 1));
        let again = apply_ssh_config(&mut data, &imp, None);
        assert_eq!((again.added, again.skipped_existing), (0, 3));
        assert_eq!(data.hosts.len(), 2);
    }

    #[test]
    fn apply_rejects_values_that_skip_validation() {
        let mut data = VaultData::default();
        let imp = ConfigImport {
            hosts: vec![ConfigHost {
                alias: "x".into(),
                hostname: "-oProxyCommand=calc".into(),
                port: Some(0),
                user: None,
                identity_files: vec![],
                proxy_jump: None,
            }],
            warnings: vec![],
        };
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(r.added, 0);
        assert!(data.hosts.is_empty());
        assert!(has_warning(&r.warnings, "x: Address"));
    }

    #[test]
    fn proxy_jump_to_alias() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config(
            "Host web\n  HostName 10.0.0.5\n  ProxyJump bastion\nHost bastion\n  HostName bastion.example.com\n  User jump\n",
        );
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(r.added, 2, "{:?}", r.warnings);
        let bastion = vault_host(&data, "bastion").id.clone();
        assert_eq!(vault_host(&data, "web").settings.jump_host, Some(bastion));
    }

    #[test]
    fn proxy_jump_to_existing_host_by_address_and_port() {
        let mut data = VaultData::default();
        let first = parse_ssh_config("Host gate\n  HostName gate.example.com\n  Port 2022\n");
        apply_ssh_config(&mut data, &first, None);
        let gate = vault_host(&data, "gate").id.clone();
        let imp = parse_ssh_config("Host web\n  ProxyJump admin@gate.example.com:2022\n");
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(r.added, 1);
        assert_eq!(vault_host(&data, "web").settings.jump_host, Some(gate));
    }

    #[test]
    fn proxy_jump_creates_new_host_once() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config(
            "Host a b\n  ProxyJump ops@[2001:db8::1]:2200\nHost c\n  ProxyJump ssh://jump.example.com\n",
        );
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(r.added, 5, "{:?}", r.warnings);
        let j = vault_host(&data, "ops@[2001:db8::1]:2200");
        assert_eq!(j.address, "2001:db8::1");
        assert_eq!(j.settings.port, Some(2200));
        assert_eq!(j.settings.username.as_deref(), Some("ops"));
        assert_eq!(j.tags, vec!["ssh-config".to_string()]);
        let jid = j.id.clone();
        assert_eq!(vault_host(&data, "a").settings.jump_host, Some(jid.clone()));
        assert_eq!(vault_host(&data, "b").settings.jump_host, Some(jid));
        let c_jump = vault_host(&data, "c").settings.jump_host.clone().unwrap();
        assert_eq!(data.host(&c_jump).unwrap().address, "jump.example.com");
    }

    #[test]
    fn proxy_jump_alias_with_user_or_port_uses_alias_address() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config(
            "Host web\n  ProxyJump admin@bastion\nHost db\n  ProxyJump bastion:2222\nHost bastion\n  HostName 192.0.2.1\n  User jump\n",
        );
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(r.added, 4, "{:?}", r.warnings);
        // Same address and port: the imported alias is used
        let bastion = vault_host(&data, "bastion").id.clone();
        assert_eq!(vault_host(&data, "web").settings.jump_host, Some(bastion));
        // Different port: new host with the alias's address
        let jid = vault_host(&data, "db").settings.jump_host.clone().unwrap();
        let j = data.host(&jid).unwrap();
        assert_eq!(
            (j.address.as_str(), j.settings.port),
            ("192.0.2.1", Some(2222))
        );
        assert_eq!(j.settings.username.as_deref(), Some("jump"));
    }

    #[test]
    fn proxy_jump_multiple_hops_none_and_invalid() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config(
            "Host a\n  ProxyJump j1,j2\nHost b\n  ProxyJump none\nHost c\n  ProxyJump -oProxyCommand=calc\nHost d\n  ProxyJump \"x:0\"\n",
        );
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(r.added, 4, "no jump hosts created");
        assert!(data.hosts.iter().all(|h| h.settings.jump_host.is_none()));
        assert!(has_warning(&r.warnings, "a: Multiple jump hosts"));
        assert!(has_warning(&r.warnings, "b: ProxyJump none"));
        assert!(has_warning(&r.warnings, "c: ProxyJump"));
        assert!(has_warning(&r.warnings, "d: ProxyJump"));
    }

    #[test]
    fn host_is_never_its_own_jump_and_loops_are_refused() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config(
            "Host self\n  ProxyJump self\nHost a\n  ProxyJump b\nHost b\n  ProxyJump a\n",
        );
        let r = apply_ssh_config(&mut data, &imp, None);
        assert_eq!(vault_host(&data, "self").settings.jump_host, None);
        assert!(has_warning(&r.warnings, "self: A host cannot be its own"));
        for h in &data.hosts {
            assert!(data.jump_chain(&h.id).is_ok(), "{}", h.label);
        }
        assert!(has_warning(&r.warnings, "loop"));
    }

    #[test]
    fn missing_group_is_reported() {
        let mut data = VaultData::default();
        let imp = parse_ssh_config("Host a\n");
        let r = apply_ssh_config(&mut data, &imp, Some(&Id::new()));
        assert_eq!(r.added, 1);
        assert_eq!(data.hosts[0].group, None);
        assert!(has_warning(&r.warnings, "group"));
    }
}
