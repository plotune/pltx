/* Host reference: the same rows written to a file, to compare with the firmware output. SPDX-License-Identifier: Apache-2.0 */
#include <stdio.h>

#include "../pltx_rec.h"

static int file_write(void *user, const void *data, size_t len) {
    return fwrite(data, 1, len, (FILE *)user) == len ? 0 : -1;
}

#include "gen.h"

static pltx_rec rec;

int main(int argc, char **argv) {
    FILE *f;
    pltx_status st;
    if (argc != 2 || !(f = fopen(argv[1], "wb"))) return 2;
    st = record(&rec, file_write, f);
    return fclose(f) == 0 && st == PLTX_OK ? 0 : 1;
}
