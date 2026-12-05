/* Thread-local storage: compiler TLS (__thread, local-exec and initial-exec
 * in a static executable), pthread keys, errno per thread. */
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include "check.h"

#define THREADS 6

static __thread int tl_counter = 100;
static __thread char tl_buf[64];
__thread int tl_extern_visible = 7;
static pthread_key_t key;

static void *worker(void *arg)
{
	intptr_t id = (intptr_t)arg;
	int bad = 0;
	if (tl_counter != 100 || tl_extern_visible != 7)
		bad++;
	for (int i = 0; i < 1000; i++)
		tl_counter += (int)id;
	tl_buf[id] = (char)id;
	pthread_setspecific(key, (void *)(id + 1));
	errno = (int)id + 1000;
	sched_yield();
	if (tl_counter != 100 + 1000 * id)
		bad++;
	if (tl_buf[id] != (char)id)
		bad++;
	if (pthread_getspecific(key) != (void *)(id + 1))
		bad++;
	if (errno != (int)id + 1000)
		bad++;
	return (void *)(intptr_t)bad;
}

int main(void)
{
	pthread_t t[THREADS];
	CHECK(pthread_key_create(&key, NULL) == 0);
	for (intptr_t i = 0; i < THREADS; i++)
		CHECK(pthread_create(&t[i], NULL, worker, (void *)i) == 0);
	for (int i = 0; i < THREADS; i++) {
		void *r;
		pthread_join(t[i], &r);
		CHECK(r == NULL);
	}
	CHECK(tl_counter == 100);
	CHECK(pthread_self() != 0);
	return finish("tls");
}
