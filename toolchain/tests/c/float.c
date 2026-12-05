/* Soft float: arithmetic, conversions, comparisons, libm, printf/strtod. */
#include <math.h>
#include <stdint.h>
#include <string.h>
#include "check.h"

static volatile double vd = 1.0 / 3.0;
static volatile float vf = 2.5f;

static int near(double a, double b)
{
	return fabs(a - b) <= 1e-12 * (fabs(b) > 1 ? fabs(b) : 1);
}

int main(void)
{
	char buf[64];
	double d = vd;
	CHECK(near(d * 3.0, 1.0));
	CHECK(near(sqrt(2.0), 1.4142135623730951));
	CHECK(near(sin(M_PI / 6), 0.5));
	CHECK(near(exp(log(10.0)), 10.0));
	CHECK(near(pow(2.0, 0.5), sqrt(2.0)));
	CHECK(near(fmod(10.5, 3.0), 1.5));
	CHECK((int)(vf * 4.0f) == 10);
	CHECK((float)d != (double)d);
	CHECK((int64_t)(-1e15 - 0.5) == -1000000000000000LL);
	CHECK((uint64_t)1.8446744073709550e19 == 18446744073709549568ULL);
	CHECK((double)(uint64_t)0xfffffffffffff800ULL == 18446744073709549568.0);
	CHECK(isnan(NAN) && isinf(1.0 / 0.0 * vd));
	CHECK(-0.0 == 0.0 && signbit(-0.0));
	snprintf(buf, sizeof(buf), "%.17g", d);
	CHECK(strcmp(buf, "0.33333333333333331") == 0);
	CHECK(strtod("6.02214076e23", NULL) == 6.02214076e23);
	snprintf(buf, sizeof(buf), "%a", 1.0);
	CHECK(strcmp(buf, "0x1p+0") == 0);
	long double ld = d;
	CHECK(ld == d);
	printf("float: 1/3 = %s, sqrt(2) = %.15f\n", "0.33333333333333331", sqrt(2.0));
	return finish("float");
}
