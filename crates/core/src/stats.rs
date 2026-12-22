//! What a server says about its load: the command that asks and the reader
//! for its answer. Complete on Linux; other Unix systems give load and disks.

/// Runs in any login shell. Sections start with `@name`; `df` comes last
/// because it hangs when a network drive is gone.
pub const PROBE: &str = "sh -c 'export LC_ALL=C
echo @cpu; grep ^cpu /proc/stat
echo @mem; cat /proc/meminfo
echo @load; cat /proc/loadavg || sysctl -n vm.loadavg
echo @up; cat /proc/uptime
echo @net; cat /proc/net/dev
echo @df; df -klP || df -kP
echo @end' 2>/dev/null";

/// One answer. A part the server does not give is `None` or empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    /// Ticks since the start: (all, idle)
    pub cpu: Option<(u64, u64)>,
    pub cores: usize,
    pub memory: Option<Usage>,
    pub swap: Option<Usage>,
    /// Average over 1, 5 and 15 minutes
    pub load: Option<[f32; 3]>,
    /// Seconds since the start
    pub uptime: Option<f64>,
    /// Bytes since the start: (received, sent)
    pub net: Option<(u64, u64)>,
    pub disks: Vec<Disk>,
}

/// In bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub used: u64,
    pub total: u64,
}

impl Usage {
    /// 0 to 1
    pub fn share(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (self.used as f64 / self.total as f64).clamp(0.0, 1.0) as f32
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    pub mount: String,
    pub usage: Usage,
}

impl Sample {
    /// `None` if nothing useful is in it (Windows, network devices).
    pub fn parse(text: &str) -> Option<Sample> {
        let mut s = Sample::default();
        let mut section = "";
        let mut mem = Memory::default();
        let mut disks: Vec<(&str, Disk)> = Vec::new();
        for line in text.lines() {
            if let Some(name) = line.strip_prefix('@') {
                section = name.trim();
                continue;
            }
            match section {
                "cpu" => match line.strip_prefix("cpu ") {
                    Some(all) => s.cpu = cpu_ticks(all),
                    None => s.cores += 1,
                },
                "mem" => mem.line(line),
                "load" => s.load = s.load.or_else(|| load(line)),
                "up" => s.uptime = line.split(' ').next().and_then(|v| v.parse().ok()),
                "net" => {
                    if let Some((rx, tx)) = interface(line) {
                        let (a, b) = s.net.unwrap_or_default();
                        s.net = Some((a.saturating_add(rx), b.saturating_add(tx)));
                    }
                }
                "df" => {
                    if let Some((device, disk)) = disk(line)
                        // The same device again: bind mounts, btrfs subvolumes
                        && !disks.iter().any(|(d, _)| *d == device)
                    {
                        disks.push((device, disk));
                    }
                }
                _ => {}
            }
        }
        (s.memory, s.swap) = (mem.memory(), mem.swap());
        s.disks = disks.into_iter().map(|(_, d)| d).collect();
        s.disks.sort_by(|a, b| {
            let root = |d: &Disk| d.mount != "/";
            let share = b.usage.share().total_cmp(&a.usage.share());
            root(a).cmp(&root(b)).then(share)
        });
        (s != Sample::default()).then_some(s)
    }

    /// CPU use since `before`, 0 to 1.
    pub fn cpu_since(&self, before: &Sample) -> Option<f32> {
        let ((all, idle), (all0, idle0)) = (self.cpu?, before.cpu?);
        let all = all.checked_sub(all0).filter(|d| *d > 0)?;
        let idle = idle.saturating_sub(idle0);
        Some((1.0 - idle as f64 / all as f64).clamp(0.0, 1.0) as f32)
    }

    /// Bytes per second since `before`: (received, sent).
    pub fn net_since(&self, before: &Sample) -> Option<(f64, f64)> {
        let secs = self.uptime? - before.uptime?;
        let ((rx, tx), (rx0, tx0)) = (self.net?, before.net?);
        (secs > 0.0).then(|| {
            let rate = |now: u64, then: u64| now.saturating_sub(then) as f64 / secs;
            (rate(rx, rx0), rate(tx, tx0))
        })
    }
}

fn cpu_ticks(line: &str) -> Option<(u64, u64)> {
    // user nice system idle iowait irq softirq steal; guest time is in user already
    let n: Vec<u64> = line
        .split_whitespace()
        .take(8)
        .map_while(|v| v.parse().ok())
        .collect();
    let idle = n.get(3)?.saturating_add(n.get(4).copied().unwrap_or(0));
    Some((n.iter().fold(0, |a, b| a.saturating_add(*b)), idle))
}

#[derive(Default)]
struct Memory {
    total: u64,
    available: Option<u64>,
    /// Free, buffers and cache: for kernels without `MemAvailable`
    loose: u64,
    swap_total: u64,
    swap_free: u64,
}

impl Memory {
    fn line(&mut self, line: &str) {
        let Some((name, rest)) = line.split_once(':') else {
            return;
        };
        let kib = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        let Some(bytes) = kib.map(|k: u64| k.saturating_mul(1024)) else {
            return;
        };
        match name {
            "MemTotal" => self.total = bytes,
            "MemAvailable" => self.available = Some(bytes),
            "MemFree" | "Buffers" | "Cached" => self.loose = self.loose.saturating_add(bytes),
            "SwapTotal" => self.swap_total = bytes,
            "SwapFree" => self.swap_free = bytes,
            _ => {}
        }
    }

    fn memory(&self) -> Option<Usage> {
        let free = self.available.unwrap_or(self.loose);
        usage(self.total, self.total.saturating_sub(free))
    }

    fn swap(&self) -> Option<Usage> {
        usage(
            self.swap_total,
            self.swap_total.saturating_sub(self.swap_free),
        )
    }
}

fn usage(total: u64, used: u64) -> Option<Usage> {
    (total > 0).then_some(Usage { used, total })
}

/// `0.52 0.58 0.59 1/467 12345` or `{ 1.23 1.45 1.67 }`
fn load(line: &str) -> Option<[f32; 3]> {
    let mut n = line
        .split_whitespace()
        .filter_map(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite());
    Some([n.next()?, n.next()?, n.next()?])
}

/// Traffic of a real network card: containers and bridges would count twice.
fn interface(line: &str) -> Option<(u64, u64)> {
    let (name, rest) = line.split_once(':')?;
    let name = name.trim();
    if name == "lo"
        || ["docker", "veth", "br-", "virbr", "cni", "flannel"]
            .iter()
            .any(|p| name.starts_with(p))
    {
        return None;
    }
    let n: Vec<u64> = rest
        .split_whitespace()
        .map_while(|v| v.parse().ok())
        .collect();
    Some((*n.first()?, *n.get(8)?))
}

/// `device blocks used available capacity% mount point`
fn disk(line: &str) -> Option<(&str, Disk)> {
    let mut parts = line.split_whitespace();
    let device = parts.next()?;
    let total: u64 = parts.next()?.parse().ok()?;
    let used: u64 = parts.next()?.parse().ok()?;
    let mount = parts.skip(2).collect::<Vec<_>>().join(" ");
    let real = device.contains('/') && !device.starts_with("/dev/loop");
    if mount.is_empty() || !(real || mount == "/") {
        return None;
    }
    let usage = usage(total.saturating_mul(1024), used.saturating_mul(1024))?;
    let mount = crate::validate::sanitize_display(&mount);
    Some((device, Disk { mount, usage }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: &str = "@cpu
cpu  1000 0 500 8000 500 0 0 0 0 0
cpu0 500 0 250 4000 250 0 0 0 0 0
cpu1 500 0 250 4000 250 0 0 0 0 0
@mem
MemTotal:        4000000 kB
MemFree:          500000 kB
MemAvailable:    3000000 kB
Buffers:          100000 kB
SwapTotal:       1000000 kB
SwapFree:         750000 kB
@load
0.52 0.58 0.59 1/467 12345
@up
3600.50 7000.00
@net
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0
  eth0: 1000 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0
docker0: 5000 1 0 0 0 0 0 0 5000 1 0 0 0 0 0 0
@df
Filesystem     1024-blocks    Used Available Capacity Mounted on
tmpfs               400000       0    400000       0% /run
/dev/loop3           60000   60000         0     100% /snap/core/1
/dev/sdb1          2000000 1900000    100000      95% /mnt/my data
/dev/sda1          1000000  250000    750000      25% /
/dev/sda1          1000000  250000    750000      25% /var/lib/bind
@end
";

    #[test]
    fn a_linux_answer_is_read() {
        let s = Sample::parse(LINUX).unwrap();
        assert_eq!((s.cpu, s.cores), (Some((10000, 8500)), 2));
        assert_eq!(s.memory.unwrap().share(), 0.25);
        assert_eq!(s.swap.unwrap().share(), 0.25);
        assert_eq!(s.load, Some([0.52, 0.58, 0.59]));
        assert_eq!(s.uptime, Some(3600.5));
        assert_eq!(s.net, Some((1000, 2000)), "only the real card");
        let mounts: Vec<&str> = s.disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/mnt/my data"]);
        assert_eq!(s.disks[1].usage.share(), 0.95);
    }

    #[test]
    fn rates_come_from_two_answers() {
        let a = Sample::parse(LINUX).unwrap();
        let mut b = a.clone();
        b.cpu = Some((10200, 8650));
        b.uptime = Some(3602.5);
        b.net = Some((3000, 2000));
        assert_eq!(b.cpu_since(&a), Some(0.25));
        assert_eq!(b.net_since(&a), Some((1000.0, 0.0)));
        // Restarted in between, or the same answer again
        assert_eq!(a.cpu_since(&b), None);
        assert_eq!(a.net_since(&a), None);
    }

    #[test]
    fn other_systems_and_nonsense_do_no_harm() {
        let mac = "@cpu\n@mem\n@load\n{ 1.50 2.00 2.50 }\n@up\n@net\n@df\n\
            Filesystem 1024-blocks Used Available Capacity Mounted on\n\
            /dev/disk3s1s1 971350180 10000000 500000000 2% /\n\
            map auto_home 0 0 0 100% /System/Volumes/Data/home\n@end\n";
        let s = Sample::parse(mac).unwrap();
        assert_eq!(s.load, Some([1.5, 2.0, 2.5]));
        assert_eq!((s.cpu, s.memory, s.disks.len()), (None, None, 1));

        for text in [
            "",
            "@cpu\n@end\n",
            "'sh' is not recognized",
            "% Invalid input",
        ] {
            assert_eq!(Sample::parse(text), None, "{text}");
        }
        let max = u64::MAX;
        let huge = format!(
            "@cpu\ncpu  {max} {max} {max} {max} {max}\n@mem\nMemTotal: {max} kB\n@load\nNaN inf x\n@net\ne: {max} 0 0 0 0 0 0 0 {max}\nf: {max} 0 0 0 0 0 0 0 {max}\n@df\n/dev/a {max} {max} 0 1% /\u{1b}[2J\n"
        );
        let s = Sample::parse(&huge).unwrap();
        assert_eq!(s.load, None);
        assert!(!s.disks[0].mount.contains('\u{1b}'));
    }
}
