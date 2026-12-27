use arch::{TargetArch, interface::interrupt::IrqDeliveryCapability};
use irq_interfaces::IrqTarget;
use platform::{TargetPlatform, interface::interrupt::InterruptControllerCapability};

/// Why an interrupt could not be registered.
#[derive(Debug, thiserror::Error)]
pub enum IrqError {
    #[error("line {0} is already in use")]
    AlreadyClaimed(u32),
    #[error("the irq table for {0:?} is not available")]
    NoTable(IrqTarget),
    #[error("{0:?} has no irq slot")]
    NoSlot(IrqTarget),
    /// The cpu side has no target to deliver to.
    #[error("no delivery target available")]
    Delivery(#[source] <TargetArch as IrqDeliveryCapability>::Error),
    /// The controller cannot route the line.
    #[error("the line could not be routed")]
    Controller(#[source] <TargetPlatform as InterruptControllerCapability>::Error),
}
