/* C11 atomics: 32-bit operations inline (ll/sc), 64-bit through libcalls,
 * compare-and-swap under contention, fences. */
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include "check.h"

#define THREADS 4
#define ROUNDS 50000

static atomic_uint a32;
static _Atomic uint64_t a64;
static atomic_int spin;
static unsigned plain;

static void *worker(void *arg)
{
	(void)arg;
	for (int i = 0; i < ROUNDS; i++) {
		atomic_fetch_add(&a32, 1);
		atomic_fetch_add_explicit(&a64, 3, memory_order_relaxed);
		int expect = 0;
		while (!atomic_compare_exchange_weak(&spin, &expect, 1))
			expect = 0;
		plain++;
		atomic_store_explicit(&spin, 0, memory_order_release);
	}
	return NULL;
}

int main(void)
{
	pthread_t t[THREADS];
	for (int i = 0; i < THREADS; i++)
		CHECK(pthread_create(&t[i], NULL, worker, NULL) == 0);
	for (int i = 0; i < THREADS; i++)
		pthread_join(t[i], NULL);
	CHECK(atomic_load(&a32) == THREADS * ROUNDS);
	CHECK(atomic_load(&a64) == 3ull * THREADS * ROUNDS);
	CHECK(plain == THREADS * ROUNDS);

	atomic_uint x = 10;
	CHECK(atomic_exchange(&x, 20) == 10);
	CHECK(atomic_fetch_sub(&x, 5) == 20);
	CHECK(atomic_fetch_or(&x, 0x100) == 15);
	CHECK(atomic_fetch_and(&x, 0xff) == 0x10f);
	CHECK(atomic_fetch_xor(&x, 1) == 0xf);
	CHECK(atomic_load(&x) == 0xe);
	_Atomic uint8_t b = 0xfe;
	CHECK(atomic_fetch_add(&b, 3) == 0xfe);
	CHECK(atomic_load(&b) == 1);
	_Atomic uint16_t h = 0xffff;
	CHECK(atomic_fetch_add(&h, 2) == 0xffff);
	CHECK(atomic_load(&h) == 1);
#ifdef __clang__
	/* Partword and word min/max: ll/sc loops with movn/movz. */
	unsigned short us = 7;
	CHECK(__atomic_fetch_max(&us, 9, __ATOMIC_SEQ_CST) == 7 && us == 9);
	CHECK(__atomic_fetch_min(&us, 3, __ATOMIC_RELAXED) == 9 && us == 3);
	signed char sc = -5;
	CHECK(__atomic_fetch_max(&sc, -7, __ATOMIC_SEQ_CST) == -5 && sc == -5);
	unsigned uw = 10;
	CHECK(__atomic_fetch_max(&uw, 0x80000000u, __ATOMIC_SEQ_CST) == 10 && uw == 0x80000000u);
#endif
	atomic_thread_fence(memory_order_seq_cst);
	return finish("atomics");
}
