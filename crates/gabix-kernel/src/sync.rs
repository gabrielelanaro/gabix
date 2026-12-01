//! Spin mutex with architecture-supplied interrupt masking.

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use spin::{Mutex, MutexGuard};

/// Enter a CPU-local critical section. Dropping the guard restores the previous IRQ state.
pub trait InterruptGuard {
    fn enter() -> Self;
}

pub struct IrqMutex<T: ?Sized, G> {
    _guard: PhantomData<fn() -> G>,
    mutex: Mutex<T>,
}

impl<T, G> IrqMutex<T, G> {
    pub const fn new(value: T) -> Self {
        Self {
            mutex: Mutex::new(value),
            _guard: PhantomData,
        }
    }
}

impl<T: ?Sized, G> IrqMutex<T, G> {
    pub fn lock(&self) -> IrqMutexGuard<'_, T, G>
    where
        G: InterruptGuard,
    {
        let interrupt_guard = G::enter();
        let mutex_guard = self.mutex.lock();
        IrqMutexGuard {
            mutex_guard,
            _interrupt_guard: interrupt_guard,
        }
    }
    /// Release a lock held by an abandoned context during a fatal panic.
    ///
    /// # Safety
    /// The caller must guarantee that no previous guard or reference can access
    /// the protected value again, including on another CPU.
    pub unsafe fn force_unlock(&self) {
        unsafe { self.mutex.force_unlock() }
    }
}

pub struct IrqMutexGuard<'a, T: ?Sized, G> {
    // Rust drops fields in declaration order: unlock before restoring interrupts.
    mutex_guard: MutexGuard<'a, T>,
    _interrupt_guard: G,
}

impl<T: ?Sized, G> Deref for IrqMutexGuard<'_, T, G> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.mutex_guard
    }
}

impl<T: ?Sized, G> DerefMut for IrqMutexGuard<'_, T, G> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.mutex_guard
    }
}
