/// FIFO queue with any number of producers and one consumer at a time.
///
/// While a queue relaxes its order, e.g. during a resize, operations may be applied out of order
/// and a guard may miss some that were deferred before it.
///
/// A completed `push` must be visible to every later `pop` and `len_bound`, even while other
/// pushes are unfinished. Queues where a stalled producer hides later items (e.g. Vyukov's linked
/// MPSC queue) do not qualify: a guard could miss an operation, or spin on a producer that was
/// interrupted.
///
/// # Safety
///
/// `push` and `len_bound` must be sound concurrently with each other and with one `pop`. No other
/// safe API may consume items through a shared reference, and handles sharing one queue (such as
/// `&Queue`) must not implement this trait, unless concurrent `pop`s are sound.
pub unsafe trait MPSCQueue {
    type Item;

    /// # Errors
    ///
    /// Returns `item` if the queue is full.
    fn push(&self, item: Self::Item) -> Result<(), Self::Item>;

    /// # Safety
    ///
    /// No other `pop` on this queue may run concurrently.
    unsafe fn pop(&self) -> Option<Self::Item>;

    /// Upper bound on the number of queued items, such as the capacity.
    fn len_bound(&self) -> usize;
}
