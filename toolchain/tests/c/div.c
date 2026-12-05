/* Integer arithmetic that relies on library helpers or that a compiler
 * might lower to instructions outside the core: 64-bit division, shifts,
 * multiplication, count leading zeros, byte swaps, rotations. */
#include <stdint.h>
#include "check.h"

static volatile uint64_t u = 0xfedcba9876543210ULL;
static volatile int64_t s = -1234567890123456789LL;
static volatile uint32_t w = 0x00012345, zero;

int main(void)
{
	CHECK(u / 7 == 0x2468acf13579be02ULL && u % 7 == 2);
	CHECK(s / 1000 == -1234567890123456LL && s % 1000 == -789);
	CHECK((u >> 37) == 0x7f6e5d4ULL && (u << 13) == 0x97530eca86420000ULL);
	CHECK((uint64_t)w * w == 0x14b65f099ULL);
	CHECK(__builtin_clz(w) == 15 && __builtin_ctz(w) == 0);
	CHECK(__builtin_popcount(w) == 7);
	CHECK(__builtin_bswap32(w) == 0x45230100u);
	CHECK(((w >> 8) | (w << 24)) == 0x45000123u);
	CHECK((int8_t)(w & 0xff) == 0x45 && (int16_t)0x8001 == -32767);
	CHECK(w / 3 == 24855 && w % 3 == 0);
	/* Division by zero is not trapped in hardware or by the compiler
	 * (-mno-check-zero-division / -mdivide-breaks): only check it returns. */
	if (zero) {
		volatile uint32_t q = w / zero;
		(void)q;
	}
	return finish("div");
}
