//! Whether there is memory for a big picture.
//!
//! Asking for it is not enough: Linux grants more than it has, and kills the
//! program that then uses it. So the free memory is looked up first.

/// Bytes that can be had without pushing other programs out, if the system
/// says (Linux only; elsewhere the allocation itself is the only test).
fn available() -> Option<u64> {
    parse_available(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn parse_available(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    let kibibytes: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    kibibytes.checked_mul(1024)
}

pub fn has_room_for(bytes: u64) -> bool {
    available().is_none_or(|available| bytes <= available)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_memory_is_read_in_bytes() {
        let meminfo = "MemTotal:       32000000 kB\nMemFree:  1 kB\nMemAvailable:    2048 kB\n";
        assert_eq!(parse_available(meminfo), Some(2048 * 1024));
        assert_eq!(parse_available("MemTotal: 5 kB\n"), None);
        assert!(!has_room_for(u64::MAX) || available().is_none());
        assert!(has_room_for(1));
    }
}
