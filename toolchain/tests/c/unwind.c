/* Stack unwinding with LLVM libunwind: _Unwind_Backtrace through several
 * frames, and setjmp/longjmp. Built with -funwind-tables. */
#include <setjmp.h>
#include <unwind.h>
#include "check.h"

static int frames;

static _Unwind_Reason_Code count(struct _Unwind_Context *ctx, void *arg)
{
	(void)arg;
	if (_Unwind_GetIP(ctx))
		frames++;
	return _URC_NO_REASON;
}

static int depth(int n);
/* Called through a volatile pointer so that the recursion stays real. */
static int (*volatile depth_ptr)(int) = depth;

__attribute__((noinline)) static int depth(int n)
{
	if (n == 0) {
		_Unwind_Backtrace(count, NULL);
		return 0;
	}
	return depth_ptr(n - 1) + 1;
}

static jmp_buf jb;

__attribute__((noinline)) static void jump(int v)
{
	longjmp(jb, v);
}

int main(void)
{
	CHECK(depth(5) == 5);
	CHECK(frames >= 7);
	printf("unwind: %d frames\n", frames);
	volatile int pass = 0;
	int v = setjmp(jb);
	if (v == 0) {
		pass = 1;
		jump(42);
	}
	CHECK(pass == 1 && v == 42);
	return finish("unwind");
}
