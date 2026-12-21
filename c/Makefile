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

build/example: pltx_rec.c pltx_rec.h example.c
	mkdir -p build
	$(CC) $(WARN) $(CFLAGS) -o $@ pltx_rec.c example.c

test: build/rec_test build/rec_test_mixed build/rec_test_small build/example
	./build/rec_test build 30
	./build/rec_test_mixed build mixed
	./build/rec_test_small build/small 10
	cd build && ./example

clean:
	rm -rf build

.PHONY: test clean
