//! Which of the power buttons are of any use on this computer.

use std::fs;

use mrrp_core::config::PowerAction;

/// What `mrrp.toml` allows and the kernel can do.
pub fn offered(allowed: &[PowerAction]) -> Vec<PowerAction> {
    let read = |file| fs::read_to_string(file).unwrap_or_default();
    let kernel = [read("/sys/power/state"), read("/sys/power/disk"), read("/proc/swaps")];
    can(allowed, kernel.each_ref().map(String::as_str))
}

fn can(allowed: &[PowerAction], [states, disk, swaps]: [&str; 3]) -> Vec<PowerAction> {
    let has = |state: &str| states.split_whitespace().any(|known| known == state);
    let is_possible = |action: &PowerAction| match action {
        PowerAction::Suspend => has("mem") || has("standby") || has("freeze"),
        // It needs a place to go to. The first line is only a heading.
        PowerAction::Hibernate => {
            let has_room = swaps.lines().skip(1).any(|swap| !swap.starts_with("/dev/zram"));
            has("disk") && !disk.contains("[disabled]") && has_room
        }
        PowerAction::Restart | PowerAction::PowerOff => true,
    };
    allowed.iter().copied().filter(is_possible).collect()
}

#[cfg(test)]
mod tests {
    use PowerAction::{Hibernate, PowerOff, Restart, Suspend};

    use super::*;

    #[test]
    fn what_the_kernel_cannot_do_is_not_offered() {
        let all = [Suspend, Hibernate, Restart, PowerOff];
        let swaps = "Filename Type Size Used Priority\n/dev/nvme0n1p3 partition 1 0 -2\n";
        let disk = "[platform] shutdown reboot suspend\n";
        assert_eq!(can(&all, ["freeze mem disk\n", disk, swaps]), all);
        assert_eq!(can(&all, ["freeze mem\n", disk, swaps]), [Suspend, Restart, PowerOff]);
        assert_eq!(can(&all, ["", "", ""]), [Restart, PowerOff]);
        for (disk, swaps) in [("[disabled]", swaps), (disk, "Filename\n"), (disk, "Filename\n/dev/zram0 partition\n")] {
            assert!(!can(&all, ["mem disk", disk, swaps]).contains(&Hibernate), "{disk} {swaps}");
        }
        assert_eq!(can(&[PowerOff], ["mem disk", disk, swaps]), [PowerOff]);
    }
}
