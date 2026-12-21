/* Bare-metal firmware for an emulated Cortex-M4 (QEMU mps2-an386): records 8 int16 channels at 1 kHz for 60 s and
 * streams the PLTX bytes out of UART0, like a logger sending its file over a serial line. UART1 gets a short report.
 * Emulation only, not a board template: it relies on QEMU loading .data straight into RAM and does not copy .data or
 * clear .bss at reset.
 * SPDX-License-Identifier: Apache-2.0 */
#include <stdint.h>
#include "../pltx_rec.h"

#define UART0 0x40004000u
#define UART1 0x40005000u
#define REG(a) (*(volatile uint32_t *)(a))

static void uart_init(uint32_t u) { REG(u + 0x10) = 16; REG(u + 8) = 1; }
static void uart_put(uint32_t u, uint8_t c) { while (REG(u + 4) & 1) {} REG(u) = c; }
static void log_s(const char *s) { while (*s) uart_put(UART1, (uint8_t)*s++); }
static void log_u(uint32_t v) { char b[12]; int n = 0; do { b[n++] = (char)('0' + v % 10); v /= 10; } while (v); while (n) uart_put(UART1, (uint8_t)b[--n]); }

static int serial_write(void *user, const void *data, size_t len) {
    const uint8_t *p = (const uint8_t *)data;
    (void)user;
    while (len--) uart_put(UART0, *p++);
    return 0;
}

#include "gen.h"

extern uint32_t _stack_bottom, _stack_top;
static pltx_rec rec;

static void semihost_exit(void) {
    register uint32_t r0 __asm__("r0") = 0x18, r1 __asm__("r1") = 0x20026;
    __asm__ volatile("bkpt 0xab" : : "r"(r0), "r"(r1));
}

void reset(void) {
    uint32_t *p;
    uint32_t used;
    pltx_status st;
    REG(0xE000ED88u) |= 0xFu << 20; /* enable the FPU */
    for (p = &_stack_bottom; p + 64 < &_stack_top; p++) *p = 0xDEADBEEFu; /* paint unused stack */
    uart_init(UART0);
    uart_init(UART1);
    st = record(&rec, serial_write, 0);
    for (p = &_stack_bottom; *p == 0xDEADBEEFu; p++) {}
    used = (uint32_t)((uint8_t *)&_stack_top - (uint8_t *)p);
    log_s("status "); log_u((uint32_t)st);
    log_s("\nsizeof(pltx_rec) "); log_u(sizeof(pltx_rec));
    log_s("\nstack high-water "); log_u(used);
    log_s("\n");
    semihost_exit();
    for (;;) {}
}

__attribute__((section(".vectors"))) const uintptr_t vectors[2] = {(uintptr_t)&_stack_top, (uintptr_t)reset};
