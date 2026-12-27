use core::{error::Error, fmt::Arguments};

pub trait SerialWriterCapability {
    type Error: Error + Send + Sync + 'static;

    fn write_str(msg: &str) -> Result<(), Self::Error>;
    fn write_fmt(args: Arguments<'_>) -> Result<(), Self::Error>;
    /// Writes out deferred messages without blocking. `false` if some are left because another
    /// context is writing.
    fn try_flush() -> bool;
}
