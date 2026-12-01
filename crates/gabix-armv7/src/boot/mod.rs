/// Bind the shared reset and exception assembly to one board binary.
#[macro_export]
macro_rules! entry_point {
    ($entry:path, $boot:literal, $uart:expr, $init_console:path, $stack:expr, $irq_stack:expr,
     $semihosting:expr, $irq:path, $svc:path, $abort:path) => {
        core::arch::global_asm!(
            include_str!(concat!($boot, "/reset.S")),
            include_str!(concat!($boot, "/vectors.S")),
            uart_base = const $uart,
            init_console = sym $init_console,
            stack_top = const $stack,
            irq_stack_top = const $irq_stack,
            rust_entry = sym $entry,
            irq_entry = sym $irq,
            svc_entry = sym $svc,
            memory_abort_entry = sym $abort,
            semihosting = const $semihosting,
        );
    };
}
