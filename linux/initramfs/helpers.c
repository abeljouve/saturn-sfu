/* SPDX-License-Identifier: GPL-2.0 */
/*
 * MIPS II-clean replacements for the libgcc integer helpers that the Debian
 * mipsel cross toolchain ships built for mips32r2 (they use clz/wsbh/rotr/mul,
 * which are outside the Taroko instruction set). Linked ahead of libgcc so the
 * linker resolves these symbols here. Portable C only; compiled for mips2 it
 * expands to shifts and loops, no r2 opcodes.
 */
typedef int si;
typedef unsigned usi;
typedef long long di;
typedef unsigned long long udi;

int __clzsi2(usi x)
{
	int n = 32, c = 16;
	do {
		usi y = x >> c;
		if (y) { n -= c; x = y; }
		c >>= 1;
	} while (c);
	return n - x;
}

int __ctzsi2(usi x)
{
	int n = 0;
	if (!x) return 32;
	while (!(x & 1)) { x >>= 1; n++; }
	return n;
}

int __clzdi2(udi x)
{
	usi hi = x >> 32;
	return hi ? __clzsi2(hi) : 32 + __clzsi2((usi)x);
}

int __ctzdi2(udi x)
{
	usi lo = (usi)x;
	return lo ? __ctzsi2(lo) : 32 + __ctzsi2(x >> 32);
}

int __ffssi2(usi x)
{
	return x ? __ctzsi2(x) + 1 : 0;
}

usi __bswapsi2(usi x)
{
	return ((x & 0x000000ffu) << 24) | ((x & 0x0000ff00u) << 8) |
	       ((x & 0x00ff0000u) >> 8) | ((x & 0xff000000u) >> 24);
}

udi __bswapdi2(udi x)
{
	return ((udi)__bswapsi2((usi)x) << 32) | __bswapsi2(x >> 32);
}
