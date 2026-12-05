/* Allocation: malloc/realloc/free patterns, calloc zeroing, large blocks
 * (mmap), aligned allocation, from several threads. */
#include <pthread.h>
#include <stdint.h>
#include <string.h>
#include "check.h"

static void *churn(void *arg)
{
	uintptr_t seed = (uintptr_t)arg * 2654435761u;
	void *slots[256] = {0};
	int bad = 0;
	for (int i = 0; i < 20000; i++) {
		seed = seed * 1103515245 + 12345;
		unsigned k = (seed >> 8) & 255;
		size_t n = (seed >> 16) % 2048 + 1;
		if (slots[k]) {
			if (((unsigned char *)slots[k])[0] != (unsigned char)k)
				bad++;
			free(slots[k]);
			slots[k] = NULL;
		} else {
			slots[k] = malloc(n);
			if (!slots[k]) {
				bad++;
				continue;
			}
			memset(slots[k], (int)k, n);
		}
	}
	for (int k = 0; k < 256; k++)
		free(slots[k]);
	return (void *)(uintptr_t)bad;
}

int main(void)
{
	char *p = malloc(10);
	CHECK(p != NULL);
	strcpy(p, "taroko");
	p = realloc(p, 100000);
	CHECK(p && strcmp(p, "taroko") == 0);
	free(p);

	unsigned char *z = calloc(4096, 16);
	CHECK(z != NULL);
	int nz = 0;
	for (int i = 0; i < 4096 * 16; i++)
		nz += z[i] != 0;
	CHECK(nz == 0);
	free(z);

	size_t big = 32 << 20;
	char *b = malloc(big);
	CHECK(b != NULL);
	if (b) {
		memset(b, 0x5a, big);
		CHECK(b[big - 1] == 0x5a);
		free(b);
	}

	void *al = NULL;
	CHECK(posix_memalign(&al, 4096, 12345) == 0);
	CHECK(((uintptr_t)al & 4095) == 0);
	free(al);

	pthread_t t[4];
	for (uintptr_t i = 0; i < 4; i++)
		pthread_create(&t[i], NULL, churn, (void *)(i + 1));
	for (int i = 0; i < 4; i++) {
		void *r;
		pthread_join(t[i], &r);
		CHECK(r == NULL);
	}
	return finish("alloc");
}
