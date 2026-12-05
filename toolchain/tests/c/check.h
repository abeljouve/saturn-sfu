/* Minimal test helpers: every failed CHECK is reported, the exit status is
 * the number of failures (capped). */
#include <stdio.h>
#include <stdlib.h>

static int failures;

#define CHECK(cond)                                                     \
	do {                                                            \
		if (!(cond)) {                                          \
			failures++;                                     \
			printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
		}                                                       \
	} while (0)

static int finish(const char *name)
{
	printf("%s: %s\n", name, failures ? "FAIL" : "ok");
	fflush(stdout);
	return failures > 100 ? 100 : failures;
}
