use core::{convert::Infallible, error::Error};

pub enum ExitCode {
    Success,
    Failure,
}

pub trait ShutdownCapability {
    type Error: Error + Send + Sync + 'static;

    /// Powers the machine off, or halts the calling cpu for good if that is not possible.
    fn shutdown(code: ExitCode) -> !;

    /// Restarts the machine. Only returns if that is not possible.
    fn restart() -> Result<Infallible, Self::Error>;
}
