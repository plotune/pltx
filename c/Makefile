# Build and run the pltx_rec tests. `make test` writes test files to build/.
CC ?= cc
CFLAGS ?= -O2
WARN = -std=c99 -Wall -Wextra -Wpedantic -Wshadow -Wconversion -Werror

build/rec_test: pltx_rec.c pltx_rec.h test/rec_test.c
	mkdir -p build
	$(CC) $(WARN) $(CFLAGS) -o $@ pltx_rec.c test/rec_test.c -lm

build/rec_test_mixed: pltx_rec.c pltx_rec.h test/rec_test.c
	mkdir -p build
	$(CC) $(WARN) $(CFLAGS) -DPLTX_SLOT=4 -o $@ pltx_rec.c test/rec_test.c -lm

build/rec_test_small: pltx_rec.c pltx_rec.h test/rec_test.c
	mkdir -p build/small
	$(CC) $(WARN) $(CFLAGS) -DPLTX_SMALL -DPLTX_PAGE=32 -DPLTX_ROUNDS=4 -o $@ pltx_rec.c test/rec_test.c -lm

# The smallest page and segment: one row per page, one page per commit.
build/rec_test_tiny: pltx_rec.c pltx_rec.h test/rec_test.c
	mkdir -p build/tiny
	$(CC) $(WARN) $(CFLAGS) -DPLTX_PAGE=1 -DPLTX_ROUNDS=1 -o $@ pltx_rec.c test/rec_test.c -lm

build/example: pltx_rec.c pltx_rec.h example.c
	mkdir -p build
	$(CC) $(WARN) $(CFLAGS) -o $@ pltx_rec.c example.c

test: build/rec_test build/rec_test_mixed build/rec_test_small build/rec_test_tiny build/example
	./build/rec_test build 30
	./build/rec_test_mixed build mixed
	./build/rec_test_small build/small 10
	./build/rec_test_tiny build/tiny 2
	cd build && ./example

clean:
	rm -rf build

.PHONY: test clean

# Emulated microcontroller run: needs arm-none-eabi-gcc (with newlib) and qemu-system-arm. Not part of `test`.
MCU = -mcpu=cortex-m4 -mthumb -mfloat-abi=hard -mfpu=fpv4-sp-d16 -std=c99 -Os -Wall -Wextra -ffunction-sections \
	-fdata-sections -nostartfiles -Wl,--gc-sections
sim: pltx_rec.c pltx_rec.h sim/fw.c sim/gen.h sim/host.c sim/link.ld
	mkdir -p build/sim
	arm-none-eabi-gcc $(MCU) $(SIM_FLAGS) -T sim/link.ld -o build/sim/fw.elf sim/fw.c pltx_rec.c -lgcc -lc
	$(CC) $(WARN) $(CFLAGS) $(SIM_FLAGS) -o build/sim/host sim/host.c pltx_rec.c
	./build/sim/host build/sim/reference.pltx
	rm -f build/sim/serial.pltx
	qemu-system-arm -M mps2-an386 -nographic -semihosting -monitor none -kernel build/sim/fw.elf \
		-serial file:build/sim/serial.pltx -serial stdio
	cmp build/sim/serial.pltx build/sim/reference.pltx && echo "serial output matches the host reference"
	arm-none-eabi-size build/sim/fw.elf

.PHONY: sim

# File sizes for one hour of 8 int16 channels at 1 kHz (see BENCHMARKS.md). Host only.
bench: pltx_rec.c pltx_rec.h sim/gen.h sim/host.c
	mkdir -p build/bench
	$(CC) $(WARN) $(CFLAGS) -DROWS=3600000L -o build/bench/typical sim/host.c pltx_rec.c
	$(CC) $(WARN) $(CFLAGS) -DROWS=3600000L -DGEN_RANDOM -o build/bench/random sim/host.c pltx_rec.c
	./build/bench/typical build/bench/typical.pltx
	./build/bench/random build/bench/random.pltx
	@wc -c build/bench/typical.pltx build/bench/random.pltx

.PHONY: bench
