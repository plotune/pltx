/* Synthetic rows shared by the firmware and the host reference. SPDX-License-Identifier: Apache-2.0 */
#ifndef ROWS
#define ROWS 60000L
#endif

static uint32_t gx = 2463534242u;

#ifndef GEN_RANDOM
static int32_t tri(long i, long period, long amp) {
    long k = i % period;
    return (int32_t)((k < period / 2 ? k : period - k) * 2L * amp / period);
}
#endif

static pltx_status record(pltx_rec *r, pltx_write_fn w, void *user) {
    static const pltx_channel ch[8] = {
        {"engine.speed", "rpm", PLTX_INT16},     {"coolant.temp", "dC", PLTX_INT16},
        {"battery.voltage", "mV", PLTX_INT16},   {"motor.current", "mA", PLTX_INT16},
        {"pedal.position", "permille", PLTX_INT16}, {"accel.x", "mg", PLTX_INT16},
        {"accel.y", "mg", PLTX_INT16},           {"accel.z", "mg", PLTX_INT16}};
    const double start = 1766300000.0;
    long i;
    int k;
    pltx_status st = pltx_rec_open(r, w, user, ch, 8, start);
    for (i = 0; i < ROWS && st == PLTX_OK; i++) {
        int16_t v[8];
        for (k = 0; k < 8; k++) {
            gx ^= gx << 13;
            gx ^= gx >> 17;
            gx ^= gx << 5;
#ifdef GEN_RANDOM
            v[k] = (int16_t)(gx & 0xffffu); /* worst case: nothing to compress */
#else
            v[k] = (int16_t)(2048 + tri(i, 1000L * (k + 1) + 7, 1500) + (int32_t)(gx % 9u) - 4);
#endif
        }
        st = pltx_rec_row(r, start + (double)i / 1000.0, v, 0);
    }
    return st == PLTX_OK ? pltx_rec_commit(r) : st;
}
