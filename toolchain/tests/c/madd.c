/* 64-bit sums of 32x32-bit products, which the compiler turns into chains of
 * madd, maddu, msub and msubu on HI/LO. The expected values come from 16-bit
 * products and explicit carries. */
#include <stdint.h>
#include "check.h"

#define NOINLINE __attribute__((noinline))

static uint32_t seed = 0x12345678;
static uint32_t rnd(void)
{
	static const uint32_t edge[] = { 0, 1, 0x7fffffff, 0x80000000, 0xffffffff, 0xffff, 0x10000 };
	seed ^= seed << 13;
	seed ^= seed >> 17;
	seed ^= seed << 5;
	return (seed & 0x700) == 0 ? edge[seed % 7] : seed;
}

struct w { uint32_t lo, hi; };

/* w += a * b, or w -= a * b, with 16-bit products only. */
static NOINLINE void ref(struct w *w, uint32_t a, uint32_t b, int is_signed, int sub)
{
	uint32_t al = a & 0xffff, ah = a >> 16, bl = b & 0xffff, bh = b >> 16;
	uint32_t ll = al * bl, m1 = ah * bl, m2 = al * bh, hi = ah * bh, lo = ll, t;
	lo += m1 << 16; hi += (m1 >> 16) + (lo < (m1 << 16));
	lo += m2 << 16; hi += (m2 >> 16) + (lo < (m2 << 16));
	if (is_signed) {
		if (a >> 31) hi -= b;
		if (b >> 31) hi -= a;
	}
	if (sub) {
		t = w->lo < lo;
		w->lo -= lo;
		w->hi -= hi + t;
	} else {
		w->lo += lo;
		w->hi += hi + (w->lo < lo);
	}
}

static int same(uint64_t v, struct w w) { return (uint32_t)v == w.lo && (uint32_t)(v >> 32) == w.hi; }

static NOINLINE uint64_t accu(uint64_t s, uint32_t a, uint32_t b) { return s + (uint64_t)a * b; }
static NOINLINE int64_t accs(int64_t s, int32_t a, int32_t b) { return s + (int64_t)a * b; }
static NOINLINE uint64_t subu(uint64_t s, uint32_t a, uint32_t b) { return s - (uint64_t)a * b; }
static NOINLINE int64_t subs(int64_t s, int32_t a, int32_t b) { return s - (int64_t)a * b; }
static NOINLINE uint64_t sum4(const uint32_t *a, const uint32_t *b)
{
	return (uint64_t)a[0] * b[0] + (uint64_t)a[1] * b[1] + (uint64_t)a[2] * b[2] + (uint64_t)a[3] * b[3];
}
static NOINLINE int64_t cross(const int32_t *a, const int32_t *b)
{
	return (int64_t)a[0] * b[1] - (int64_t)a[1] * b[0];
}
static NOINLINE uint64_t partial(uint64_t s, const uint32_t *a, const uint32_t *b, uint64_t *mid)
{
	s += (uint64_t)a[0] * b[0];
	*mid = s;
	return s + (uint64_t)a[1] * b[1];
}
static NOINLINE uint64_t dot(const uint32_t *a, const uint32_t *b, int n)
{
	uint64_t s = 0;
	for (int i = 0; i < n; i++)
		s += (uint64_t)a[i] * b[i];
	return s;
}
static NOINLINE uint64_t constant(uint64_t s, uint32_t a) { return s + (uint64_t)a * 0xfffffc2fu; }
static NOINLINE uint64_t masked(uint64_t s, uint64_t a, uint64_t b) { return s + (a & 0x3ffffff) * (b & 0xffffffff); }
/* Not a product of two values of the same signedness. */
static NOINLINE int64_t mixed(int64_t s, uint32_t a, int32_t b) { return s + (int64_t)a * b; }
/* The accumulator lives across a call and another multiplication. */
static NOINLINE uint64_t spill(uint64_t s, uint32_t a, uint32_t b)
{
	uint64_t x = accu(s, a, b) + (uint64_t)a * a;
	return x + (uint64_t)(a * b) * b;
}

int main(void)
{
	for (int n = 0; n < 200000; n++) {
		uint32_t a[4] = { rnd(), rnd(), rnd(), rnd() }, b[4] = { rnd(), rnd(), rnd(), rnd() };
		struct w s0 = { rnd(), rnd() }, w;
		uint64_t s = (uint64_t)s0.hi << 32 | s0.lo, mid;

		w = s0; ref(&w, a[0], b[0], 0, 0); CHECK(same(accu(s, a[0], b[0]), w));
		w = s0; ref(&w, a[0], b[0], 1, 0); CHECK(same(accs(s, a[0], b[0]), w));
		w = s0; ref(&w, a[0], b[0], 0, 1); CHECK(same(subu(s, a[0], b[0]), w));
		w = s0; ref(&w, a[0], b[0], 1, 1); CHECK(same(subs(s, a[0], b[0]), w));
		w = (struct w){ 0, 0 };
		for (int i = 0; i < 4; i++)
			ref(&w, a[i], b[i], 0, 0);
		CHECK(same(sum4(a, b), w));
		CHECK(same(dot(a, b, 4), w));
		w = (struct w){ 0, 0 };
		ref(&w, a[0], b[1], 1, 0); ref(&w, a[1], b[0], 1, 1);
		CHECK(same(cross((int32_t *)a, (int32_t *)b), w));
		uint64_t r = partial(s, a, b, &mid);
		w = s0; ref(&w, a[0], b[0], 0, 0); CHECK(same(mid, w));
		ref(&w, a[1], b[1], 0, 0); CHECK(same(r, w));
		w = s0; ref(&w, a[0], 0xfffffc2fu, 0, 0); CHECK(same(constant(s, a[0]), w));
		w = s0; ref(&w, a[0] & 0x3ffffff, b[0], 0, 0);
		CHECK(same(masked(s, (uint64_t)a[1] << 32 | a[0], (uint64_t)b[1] << 32 | b[0]), w));
		w = s0; ref(&w, a[0], b[0], 1, 0);
		if (a[0] >> 31) w.hi += b[0];
		CHECK(same(mixed(s, a[0], b[0]), w));
		w = s0; ref(&w, a[0], b[0], 0, 0); ref(&w, a[0], a[0], 0, 0); ref(&w, a[0] * b[0], b[0], 0, 0);
		CHECK(same(spill(s, a[0], b[0]), w));
		if (failures)
			break;
	}
	return finish("madd");
}
