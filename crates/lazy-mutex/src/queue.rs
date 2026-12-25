/// FIFO queue with any number of producers and one consumer at a time.
///
/// A completed `push` must be visible to every later `pop` and `len_bound`, even while other
/// pushes are unfinished.
///
/// # Safety
///
/// `push` and `len_bound` must be sound concurrently with each other and with one `pop`. No other
/// safe API may consume items through a shared reference, and handles sharing one queue (such as
/// `&Queue`) must not implement this trait, unless concurrent `pop`s are sound (i.e. the queue is a `MPMCQueue`).
pub unsafe trait MPSCQueue {
    type Item;

    /// Attempts to push an item into the queue.
    ///
    /// # Errors
    ///
    /// Returns `item` if the queue is full.
    fn push(&self, item: Self::Item) -> Result<(), Self::Item>;

    /// Attempts to pop an item from the queue.
    ///
    /// # Safety
    ///
    /// No other `pop` on this queue may run concurrently.
    unsafe fn pop(&self) -> Option<Self::Item>;

    /// Upper bound on the number of queued items.
    fn len_bound(&self) -> usize;
}
