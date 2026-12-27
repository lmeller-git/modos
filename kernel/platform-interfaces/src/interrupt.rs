//! Platform interrupt-controller capability.
//!
//! Interface as needed by the `irq` crate.

use core::{error::Error, fmt::Debug};

pub use irq_interfaces::{IrqSpec, IrqTarget, Polarity, TriggerMode};

/// Controller-side interrupt routing
///
/// The `irq` core guarantees line uniqueness and only calls `mask`/`unmask`/`unroute` with lines
/// `route` returned and it still owns, so these operations are infallible and keep no claim state
/// of their own.
pub trait InterruptControllerCapability {
    /// A routed line, resolved to whatever the controller needs to reach it.
    type Line: Copy + Debug + Send + Sync + 'static;

    type Error: Error + Send + Sync + 'static;

    /// Routes `spec` to `target`, leaving the line masked.
    ///
    /// Fails if no controller covers the line, firmware reserved it, or the target cannot be
    /// programmed.
    fn route(spec: IrqSpec, target: IrqTarget) -> Result<Self::Line, Self::Error>;

    /// Masks a routed line. Callable from interrupt context.
    fn mask(line: Self::Line);

    /// Unmasks a routed line. Callable from interrupt context.
    fn unmask(line: Self::Line);

    /// Masks the line and parks it on a harmless target, so it can be routed again.
    fn unroute(line: Self::Line);
}
