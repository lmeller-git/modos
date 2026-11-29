/// Logical ID of a CPU core.
///
/// The ids of a system with `n` cores are exactly `0..n`. This is a name, not a proof: the arch
/// checks ids from outside with `CpuDataCapability::contains`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct CpuId(usize);

impl CpuId {
    /// Returns the raw logical id.
    pub const fn value(self) -> usize {
        self.0
    }

    /// Constructs a [`CpuId`] from a raw logical id.
    pub const fn new(raw: usize) -> Self {
        Self(raw)
    }
}
