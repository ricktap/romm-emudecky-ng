//! The kernel's mount table, read from `/proc/mounts`.

use crate::services::ports::MountTable;

pub struct ProcMounts;

impl MountTable for ProcMounts {
    fn read(&self) -> std::io::Result<String> {
        std::fs::read_to_string("/proc/mounts")
    }
}
