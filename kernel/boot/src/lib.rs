#![no_std]

extern crate alloc;

use alloc::boxed::Box;

use kernel_types::{addr::PhysAddr, hhdm::Hhdm};

use crate::{
    cmdline::Cmdline,
    memmap::{MemoryMap, Region},
    mp::{CpuTableError, MpBootInfo},
};

pub mod cmdline;
#[cfg(feature = "limine")]
mod limine;
pub mod memmap;
pub mod mp;

#[cfg(test)]
extern crate std;

/// Why the bootloader's data cannot be used. Data it does not provide is `None` instead.
#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum BootInfoError {
    #[error("the kernel was built without a boot protocol")]
    NoProtocol,
    #[error("the bootloader does not support protocol revision {requested}, it uses {actual:?}")]
    UnsupportedRevision { requested: u64, actual: Option<u64> },
    #[error("the bootloader's cpu list is invalid")]
    Cpus(#[from] CpuTableError),
}

pub struct BootLoaderInfo<'a> {
    pub name: &'a str,
    pub version: &'a str,
}

pub struct EarlyBootInfo<'a> {
    pub hhdm: Option<Hhdm>,
    pub bootloader_info: Option<BootLoaderInfo<'a>>,
    pub rsdp: Option<PhysAddr>,
    pub memmap: Option<MemoryMap<'a>>,
    pub tsc_hz: Option<u64>,
    pub cmdline: Option<Cmdline<'a>>,
}

impl<'a> EarlyBootInfo<'a> {
    pub fn into_late(&self) -> Result<LateBootInfo, BootInfoError> {
        build_late_bootinfo(self)
    }
}

pub struct LateBootInfo {
    pub hhdm: Option<Hhdm>,
    pub bootloader_info: Option<BootLoaderInfo<'static>>,
    pub rsdp: Option<PhysAddr>,
    pub memmap: Option<Box<[Region]>>,
    pub mp_info: Option<MpBootInfo>,
    pub tsc_hz: Option<u64>,
    pub cmdline: Option<Cmdline<'static>>,
}

pub fn build_bootinfo<'a>() -> Result<EarlyBootInfo<'a>, BootInfoError> {
    #[cfg(feature = "limine")]
    return limine::build_early_bootinfo();
    #[cfg(not(feature = "limine"))]
    Err(BootInfoError::NoProtocol)
}

fn build_late_bootinfo(early_boot: &EarlyBootInfo<'_>) -> Result<LateBootInfo, BootInfoError> {
    #[cfg(feature = "limine")]
    return limine::build_late_bootinfo(early_boot);
    #[cfg(not(feature = "limine"))]
    {
        let _ = early_boot;
        Err(BootInfoError::NoProtocol)
    }
}
