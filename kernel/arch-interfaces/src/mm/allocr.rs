use core::error::Error;

use kernel_types::frame::{FRAME_4KIB_SIZE, PhysMemoryFrame};

pub trait FrameAllocator<const SIZE: usize> {
    type Error: Error + Send + Sync + 'static;

    fn allocate(&mut self) -> Result<PhysMemoryFrame<SIZE>, Self::Error>;
}

pub trait FrameDeallocator<const SIZE: usize> {
    type Error: Error + Send + Sync + 'static;

    /// # Safety
    /// The caller has to ensure that the deallocated frame is not in use anywhere.
    unsafe fn deallocate(&mut self, frame: PhysMemoryFrame<SIZE>) -> Result<(), Self::Error>;
}

pub trait FrameAllocatorCapability<const SIZE: usize = FRAME_4KIB_SIZE> {
    type Error: Error + Send + Sync + 'static;

    fn allocate() -> Result<PhysMemoryFrame<SIZE>, Self::Error>;
}

pub trait FrameDeallocatorCapability<const SIZE: usize = FRAME_4KIB_SIZE> {
    type Error: Error + Send + Sync + 'static;

    /// # Safety
    /// The caller has to ensure that the deallocated frame is not in use anywhere.
    unsafe fn deallocate(frame: PhysMemoryFrame<SIZE>) -> Result<(), Self::Error>;
}
