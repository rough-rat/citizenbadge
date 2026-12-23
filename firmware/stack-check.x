/* Everything between the end of .bss and the top of RAM is stack. An overflow silently corrupts
 * .bss (the BLE library's globals sit at its end), so keep a generous margin. */
ASSERT(_stack_top - _ebss >= 0x1000,
       "badge-40c3: less than 4 KB of RAM left for the stack (end of .bss is too close to the top of RAM)")
