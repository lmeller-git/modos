# LazyMutex

<!-- cargo-rdme start -->

A mutex whose value can be updated lazily.

[`LazyMutex::defer`](https://docs.rs/lazy-mutex/latest/lazy_mutex/struct.LazyMutex.html#method.defer) queues an operation and returns instead of locking the mutex. The operation will be applied before access to the wrapped `T` is granted.
[`LazyMutex::defer`](https://docs.rs/lazy-mutex/latest/lazy_mutex/struct.LazyMutex.html#method.defer) inherits the wrapped queue's guarantees.

A guard sees every operation whose `defer` happened before the `lock` that returned it.
Operations take effect when applied, in queue order. If nobody locks again they stay queued,
so an [`Op`](https://docs.rs/lazy-mutex/latest/lazy_mutex/trait.Op.html) should not have side-effects that anything but a guard waits for.

```rust
use lazy_mutex::{LazyMutex, MPSCQueue, Op, lock_api::RawMutex};

#[derive(Default)]
struct Stats {
    received: usize,
    errors: usize,
}

enum Event {
    Received(usize),
    Error,
}

impl Op<Stats> for Event {
    fn apply(self, stats: &mut Stats) {
        match self {
            Self::Received(n) => stats.received += n,
            Self::Error => stats.errors += 1,
        }
    }
}

fn on_interrupt<R, Q>(stats: &LazyMutex<R, Stats, Q>, n: usize)
where
    R: RawMutex,
    Q: MPSCQueue<Item = Event>,
{
    if let Err(_event) = stats.defer(Event::Received(n)) {
        // Full: drop, count or fold the event.
    }
}

fn take<R, Q>(stats: &LazyMutex<R, Stats, Q>) -> Stats
where
    R: RawMutex,
    Q: MPSCQueue<Item = Event>,
{
    core::mem::take(&mut *stats.lock())
}
```

## Features

- `nblf-queue` (default): implements [`MPSCQueue`](https://docs.rs/lazy-mutex/latest/lazy_mutex/queue/trait.MPSCQueue.html) for `nblf_queue::StaticQueue` and adds
  `StaticLazyMutex`, which can be built in a `static`.
- `pool`: the same for `nblf_queue::PooledStaticQueue` with `PooledStaticLazyMutex`, for
  operations of any type, without allocating.
- `alloc`: the same for `nblf_queue::PooledQueue` with `PooledLazyMutex`, for operations of any
  type.

<!-- cargo-rdme end -->
