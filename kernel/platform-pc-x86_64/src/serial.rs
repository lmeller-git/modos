//! Text output shared by normal and interrupt context.
//!
//! With interrupts enabled, printing waits for the port. With interrupts disabled it never waits or
//! allocates: if the port is taken, the text is queued for the next context that can write it.

use core::{
    fmt::{self, Arguments, Write},
    marker::PhantomData,
    sync::atomic::{AtomicUsize, Ordering, fence},
};

use arch_interfaces::interrupt::InterruptHandlerCapability;
use kernel_sync::RawSpinMutex;
use lazy_mutex::{LazyMutexGuard, Op, PooledStaticLazyMutex};

/// Queued messages, one cache line each.
const QUEUE_LEN: usize = 64;

/// A port `W` that can be printed to from any context as described by `C`.
pub(crate) struct Console<W, C> {
    /// A `LazyMutex` around a raw `Port`.
    port: PooledStaticLazyMutex<RawSpinMutex, Port<W>, Message, QUEUE_LEN>,
    /// Total messages ever queued.
    queued: AtomicUsize,
    /// Total messages ever dequeued.
    dequeued: AtomicUsize,
    /// Prints cut short by a full queue and not reported yet.
    lost: AtomicUsize,
    _ctx: PhantomData<fn() -> C>,
}

impl<W, C> Console<W, C> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            port: PooledStaticLazyMutex::new(Port {
                out,
                deferred_written: 0,
            }),
            queued: AtomicUsize::new(0),
            dequeued: AtomicUsize::new(0),
            lost: AtomicUsize::new(0),
            _ctx: PhantomData,
        }
    }
}

impl<W: Write, C> Console<W, C> {
    /// Writes queued messages until none are left (`true`) or the port is taken (`false`), in
    /// which case its holder writes them.
    pub(crate) fn try_flush(&self) -> bool {
        loop {
            // Orders releasing the port before reading `queued`, and queueing before `try_lock`:
            // either the holder sees the message or its producer gets the port.
            fence(Ordering::SeqCst);
            if !self.is_dirty() {
                return true;
            }
            let Some(port) = self.port.try_lock() else {
                return false;
            };
            // Update the dequeued and lost stamps
            _ = self.write(port, format_args!(""));
        }
    }

    fn is_dirty(&self) -> bool {
        let dequeued = self.dequeued.load(Ordering::Relaxed);
        let queued = self.queued.load(Ordering::Relaxed);
        // Negative while a producer has pushed but not counted its message.
        queued.wrapping_sub(dequeued).cast_signed() > 0
    }

    fn write(
        &self,
        mut port: LazyMutexGuard<'_, RawSpinMutex, Port<W>>,
        args: Arguments<'_>,
    ) -> fmt::Result {
        self.dequeued
            .store(port.deferred_written, Ordering::Relaxed);
        let lost = self.lost.swap(0, Ordering::Relaxed);
        if lost > 0 {
            writeln!(port.out, "[serial] queue full, {lost} messages cut short")?;
        }
        port.out.write_fmt(args)
    }

    fn defer(&self, args: Arguments<'_>) -> fmt::Result {
        let mut chunks = Chunks::new(|message| self.push(message));
        let result = match args.as_str() {
            Some(text) => {
                chunks.push(Message::Static(text));
                Ok(())
            }
            None => chunks.write_fmt(args),
        };
        if chunks.finish().is_err() {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    fn push(&self, message: Message) -> Result<(), QueueFull> {
        self.port.defer(message).map_err(|_| QueueFull)?;
        self.queued.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

impl<W: Write, C: InterruptHandlerCapability> Console<W, C> {
    /// Prints `args`, or defers them if interrupts are disabled and the port is taken.
    pub(crate) fn print(&self, args: Arguments<'_>) -> fmt::Result {
        let port = C::is_enabled()
            .then(|| self.port.lock())
            .or_else(|| self.port.try_lock());

        let result = match port {
            Some(port) => self.write(port, args),
            None => self.defer(args),
        };

        // FIXME: Note that this is potentially unbounded, which may be unwanted in some contexts. We may want to move this elsewhere in the future.
        self.try_flush();
        result
    }
}

/// Text to print later.
#[repr(align(64))]
enum Message {
    Static(&'static str),
    Inline(Inline),
}

impl<W: Write> Op<Port<W>> for Message {
    fn apply(self, port: &mut Port<W>) {
        let text = match &self {
            Self::Static(text) => text,
            Self::Inline(text) => text.as_str(),
        };
        // Its printer is gone, so nobody can handle an error.
        // We could also panic or log the error here, but in general it seems better to just drop stuff.
        _ = port.out.write_str(text);
        port.deferred_written = port.deferred_written.wrapping_add(1);
    }
}

const _: () = assert!(size_of::<Option<Message>>() == 64);

struct Port<W> {
    out: W,
    /// Total messages ever written from a deferred context.
    deferred_written: usize,
}

/// A short string.
struct Inline {
    len: u8,
    buf: [u8; Self::CAPACITY],
}

impl Inline {
    /// Fills a [`Message`] up to 64 bytes.
    const CAPACITY: usize = 62;

    const fn new() -> Self {
        Self {
            len: 0,
            buf: [0; Self::CAPACITY],
        }
    }

    fn as_str(&self) -> &str {
        str::from_utf8(&self.buf[..usize::from(self.len)]).expect("only whole chars are appended")
    }

    /// Appends the chars of `text` that fit and returns the rest.
    fn append<'a>(&mut self, text: &'a str) -> &'a str {
        let len = usize::from(self.len);
        let (head, rest) = text.split_at(text.floor_char_boundary(Self::CAPACITY - len));
        self.buf[len..len + head.len()].copy_from_slice(head.as_bytes());
        self.len += u8::try_from(head.len()).expect("at most `CAPACITY`");
        rest
    }
}

/// Error due to a full queue.
struct QueueFull;

/// Splits formatted text into messages for `push`. Once that fails, the rest is discarded.
struct Chunks<F> {
    push: F,
    current: Inline,
    state: Result<(), QueueFull>,
}

impl<F: FnMut(Message) -> Result<(), QueueFull>> Chunks<F> {
    fn new(push: F) -> Self {
        Self {
            push,
            current: Inline::new(),
            state: Ok(()),
        }
    }

    fn push(&mut self, message: Message) {
        if self.state.is_ok() {
            self.state = (self.push)(message);
        }
    }

    fn push_current(&mut self) {
        let current = core::mem::replace(&mut self.current, Inline::new());
        self.push(Message::Inline(current));
    }

    fn finish(mut self) -> Result<(), QueueFull> {
        if self.current.len > 0 {
            self.push_current();
        }
        self.state
    }
}

impl<F: FnMut(Message) -> Result<(), QueueFull>> Write for Chunks<F> {
    fn write_str(&mut self, mut text: &str) -> fmt::Result {
        loop {
            text = self.current.append(text);
            if text.is_empty() {
                return Ok(());
            }
            self.push_current();
        }
    }
}

// The queue's atomics only work inside a model under loom and shuttle.
#[cfg(all(test, not(any(loom, shuttle))))]
mod tests {
    use alloc::{format, string::String, vec::Vec};
    use core::{
        alloc::{GlobalAlloc, Layout},
        cell::Cell,
    };
    use std::{alloc::System, thread, thread_local};

    use proptest::prelude::*;
    use test_host::{FakeIrq, config};

    use super::*;

    type TestConsole = Console<String, FakeIrq>;

    fn console() -> TestConsole {
        Console::new(String::new())
    }

    /// What was printed. Nothing may be left for a later print to write.
    fn output(console: TestConsole) -> String {
        assert!(!console.is_dirty(), "messages left in the queue");
        console.port.into_inner().out
    }

    /// Runs `f` as an interrupt handler on this CPU.
    fn interrupt(f: impl FnOnce()) {
        FakeIrq::without_interrupts(f);
    }

    /// Prints to its console from an interrupt while being formatted, with the port taken.
    struct Interrupted<'a>(&'a TestConsole, &'a [String]);

    impl fmt::Display for Interrupted<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            interrupt(|| {
                for text in self.1 {
                    self.0.print(format_args!("{text}")).unwrap();
                }
                self.0.print(format_args!("static")).unwrap();
            });
            f.write_str("outer,")
        }
    }

    proptest! {
        #![proptest_config(config())]

        /// Text of any length printed by an interrupt comes out whole and in order as soon as the
        /// print it interrupted is done.
        #[test]
        fn interrupted(texts in prop::collection::vec("\\PC{0,150}", 0..6)) {
            let console = console();
            console.print(format_args!("{}", Interrupted(&console, &texts))).unwrap();
            prop_assert_eq!(output(console), format!("outer,{}static", texts.concat()));
        }
    }

    /// Masked printing writes directly if the port is free.
    #[test]
    fn masked() {
        let console = console();
        let long = "x".repeat(QUEUE_LEN * Inline::CAPACITY * 2);
        interrupt(|| console.print(format_args!("{long}")).unwrap());
        assert_eq!(output(console), long);
    }

    /// A full queue keeps the start of the text, reports the loss once, and recovers.
    #[test]
    fn full() {
        let console = console();
        let fits = "x".repeat(QUEUE_LEN * Inline::CAPACITY);
        let texts = [format!("{fits}y"), "z".into()];
        console
            .print(format_args!("{}", Interrupted(&console, &texts)))
            .unwrap();
        console.print(format_args!("after")).unwrap();
        // The long text, "z" and "static".
        let lost = "[serial] queue full, 3 messages cut short\n";
        assert_eq!(output(console), format!("outer,{fits}{lost}after"));
    }

    /// Counts the allocations of each thread.
    struct CountingAlloc;

    thread_local!(static ALLOCATIONS: Cell<usize> = const { Cell::new(0) });

    // SAFETY: forwards to `System`, and counting neither allocates nor unwinds.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCATIONS.set(ALLOCATIONS.get() + 1);
            // SAFETY: upheld by the caller.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: upheld by the caller, and `ptr` came from `System`.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOC: CountingAlloc = CountingAlloc;

    fn allocations(f: impl FnOnce()) -> usize {
        let before = ALLOCATIONS.get();
        f();
        ALLOCATIONS.get() - before
    }

    struct Discard;

    impl Write for Discard {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            Ok(())
        }
    }

    /// Masked printing never allocates: not when deferring, with a full queue, or when draining it.
    #[test]
    fn no_alloc() {
        let console = Console::<_, FakeIrq>::new(Discard);
        let long = "x".repeat(QUEUE_LEN * Inline::CAPACITY);
        let print = || {
            interrupt(|| {
                console.print(format_args!("static")).unwrap();
                console
                    .print(format_args!("{:#x} {:?}", 42, Some(1.5)))
                    .unwrap();
                console.print(format_args!("{long}")).unwrap();
            });
        };

        let port = console.port.lock();
        assert_eq!(allocations(print), 0);
        assert!(console.is_dirty() && console.lost.load(Ordering::Relaxed) > 0);
        drop(port);

        assert_eq!(allocations(print), 0);
        assert!(!console.is_dirty());
        assert_ne!(allocations(|| drop(long.clone())), 0);
    }

    /// Text cut short stays cut, even if the queue has room again.
    #[test]
    fn no_gaps() {
        let mut calls = 0;
        let mut chunks = Chunks::new(|_| {
            calls += 1;
            if calls == 2 { Err(QueueFull) } else { Ok(()) }
        });
        chunks.write_str(&"x".repeat(Inline::CAPACITY * 4)).unwrap();
        assert!(chunks.finish().is_err());
        assert_eq!(calls, 2);
    }

    /// Every message is written or counted as lost by the time all printers are done.
    #[test]
    fn concurrent() {
        #[cfg(miri)]
        const LINES: usize = 30;
        #[cfg(not(miri))]
        const LINES: usize = 20_000;
        const CPUS: usize = 4;

        let console = console();
        thread::scope(|s| {
            for cpu in 0..CPUS {
                let console = &console;
                s.spawn(move || {
                    for line in 0..LINES {
                        let print = || console.print(format_args!("{cpu} {line}\n")).unwrap();
                        if cpu % 2 == 0 {
                            print();
                        } else {
                            interrupt(print);
                        }
                    }
                });
            }
        });

        let mut lost = console.lost.load(Ordering::Relaxed);
        let mut seen: Vec<Vec<usize>> = (0..CPUS).map(|_| Vec::new()).collect();
        for line in output(console).lines() {
            if let Some(rest) = line.strip_prefix("[serial] queue full, ") {
                lost += rest.split(' ').next().unwrap().parse::<usize>().unwrap();
            } else {
                let (cpu, line) = line.split_once(' ').unwrap();
                seen[cpu.parse::<usize>().unwrap()].push(line.parse().unwrap());
            }
        }
        assert_eq!(
            seen.iter().map(Vec::len).sum::<usize>() + lost,
            CPUS * LINES
        );
        for lines in seen {
            assert!(lines.is_sorted_by(|a, b| a < b), "reordered or repeated");
        }
    }
}
