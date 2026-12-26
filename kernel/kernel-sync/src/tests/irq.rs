use arch_interfaces::interrupt::InterruptHandlerCapability;
use test_host::FakeIrq;

use super::utils::{self, IrqOffLock};
use crate::{IrqMutex, RawIrqMutex};

type Lock = IrqMutex<IrqOffLock, FakeIrq, ()>;

#[test]
fn exclusion() {
    utils::exclusion::<RawIrqMutex<IrqOffLock, FakeIrq>>();
}

/// Guards keep interrupts off and leave the state they found, whatever it was.
#[test]
fn state() {
    for enabled in [true, false] {
        if enabled {
            FakeIrq::enable();
        } else {
            FakeIrq::disable();
        }
        let (outer, inner) = (Lock::new(()), Lock::new(()));

        for lock in [|l| Lock::lock(l), |l| Lock::try_lock(l).unwrap()] {
            let guard = lock(&outer);
            assert!(!FakeIrq::is_enabled());
            drop(lock(&inner));
            assert!(!FakeIrq::is_enabled(), "nested guard enabled interrupts");
            assert!(outer.try_lock().is_none());
            assert!(!FakeIrq::is_enabled(), "failed try_lock enabled interrupts");
            drop(guard);
            assert_eq!(FakeIrq::is_enabled(), enabled);
        }

        // Held by another CPU: the failed attempt restores the state.
        std::thread::scope(|s| {
            let (locked, wait_locked) = std::sync::mpsc::channel();
            let (done, wait_done) = std::sync::mpsc::channel::<()>();
            let outer = &outer;
            s.spawn(move || {
                let _guard = outer.lock();
                locked.send(()).unwrap();
                wait_done.recv().unwrap();
            });
            wait_locked.recv().unwrap();
            assert!(outer.try_lock().is_none());
            assert_eq!(FakeIrq::is_enabled(), enabled);
            done.send(()).unwrap();
        });
    }
}
