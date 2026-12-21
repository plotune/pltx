/* Record two int16 channels at 1 kHz for 10 seconds into example.pltx. SPDX-License-Identifier: Apache-2.0 */
#include <stdio.h>

#include "pltx_rec.h"

static int write_file(void *user, const void *data, size_t len) {
    return fwrite(data, 1, len, (FILE *)user) == len ? 0 : -1;
}

static pltx_rec rec; /* about 8 KB with the default macros; keep it out of the stack */

int main(void) {
    static const pltx_channel channels[2] = {
        {"battery.voltage", "mV", PLTX_INT16},
        {"motor.current", "mA", PLTX_INT16},
    };
    const double start = 1766300000.0; /* Unix seconds, from your clock */
    FILE *f = fopen("example.pltx", "wb");
    long i;
    if (!f || pltx_rec_open(&rec, write_file, f, channels, 2, start) != PLTX_OK) return 1;
    for (i = 0; i < 10000; i++) {
        int16_t values[2];
        values[0] = (int16_t)(12000 + i % 100); /* read your ADC here */
        values[1] = (int16_t)(i % 500);
        if (pltx_rec_row(&rec, start + (double)i / 1000.0, values, NULL) != PLTX_OK) return 1;
    }
    if (pltx_rec_commit(&rec) != PLTX_OK) return 1;
    return fclose(f) == 0 ? 0 : 1;
}
