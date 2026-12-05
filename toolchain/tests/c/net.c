/* Basic networking on the loopback interface: TCP echo through a server
 * thread, UDP datagram, poll, getaddrinfo for a numeric address. */
#include <arpa/inet.h>
#include <netdb.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
#include "check.h"

static int lfd;

static void *server(void *arg)
{
	(void)arg;
	int c = accept(lfd, NULL, NULL);
	if (c < 0)
		return (void *)1;
	char buf[256];
	ssize_t n;
	while ((n = read(c, buf, sizeof(buf))) > 0)
		write(c, buf, (size_t)n);
	close(c);
	return NULL;
}

int main(void)
{
	struct sockaddr_in a = {0};
	socklen_t len = sizeof(a);
	a.sin_family = AF_INET;
	a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
	lfd = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
	CHECK(lfd >= 0);
	CHECK(bind(lfd, (struct sockaddr *)&a, sizeof(a)) == 0);
	CHECK(listen(lfd, 4) == 0);
	CHECK(getsockname(lfd, (struct sockaddr *)&a, &len) == 0);
	pthread_t t;
	pthread_create(&t, NULL, server, NULL);

	int c = socket(AF_INET, SOCK_STREAM, 0);
	CHECK(connect(c, (struct sockaddr *)&a, sizeof(a)) == 0);
	const char msg[] = "taroko tcp echo";
	CHECK(write(c, msg, sizeof(msg)) == (ssize_t)sizeof(msg));
	struct pollfd pfd = {c, POLLIN, 0};
	CHECK(poll(&pfd, 1, 5000) == 1);
	char buf[64] = {0};
	size_t got = 0;
	while (got < sizeof(msg)) {
		ssize_t n = read(c, buf + got, sizeof(buf) - got);
		if (n <= 0)
			break;
		got += (size_t)n;
	}
	CHECK(got == sizeof(msg) && memcmp(buf, msg, sizeof(msg)) == 0);
	close(c);
	void *r;
	pthread_join(t, &r);
	CHECK(r == NULL);
	close(lfd);

	int u1 = socket(AF_INET, SOCK_DGRAM, 0), u2 = socket(AF_INET, SOCK_DGRAM, 0);
	struct sockaddr_in ua = {0};
	ua.sin_family = AF_INET;
	ua.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
	len = sizeof(ua);
	CHECK(bind(u1, (struct sockaddr *)&ua, sizeof(ua)) == 0);
	CHECK(getsockname(u1, (struct sockaddr *)&ua, &len) == 0);
	CHECK(sendto(u2, "dgram", 5, 0, (struct sockaddr *)&ua, sizeof(ua)) == 5);
	CHECK(recv(u1, buf, sizeof(buf), 0) == 5 && memcmp(buf, "dgram", 5) == 0);
	close(u1);
	close(u2);

	struct addrinfo hints = {0}, *res = NULL;
	hints.ai_family = AF_INET;
	hints.ai_flags = AI_NUMERICHOST;
	CHECK(getaddrinfo("127.0.0.1", "80", &hints, &res) == 0 && res);
	if (res)
		freeaddrinfo(res);
	return finish("net");
}
