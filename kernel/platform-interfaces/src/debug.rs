/// Raw byte channel to the host for debug purposes.
pub trait DebugOutCapability {
    /// This method should be lock free.
    fn write_debug(bytes: &[u8]);
}
